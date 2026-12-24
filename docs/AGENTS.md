# Agents (experimental)

IceAge's rules judge every change from Iceberg metadata and from builds it runs itself. Agents
sit on top of that and do two jobs, the two our experiments found worth paying a model for:

| Job | What the agent does | What IceAge does, without a model |
| --- | --- | --- |
| **Explain a hold** | Turns the rules' findings on a held watched table into a plain explanation, questions for the producer, and next steps. | Reads snapshot summaries and file statistics, decides HOLD or ADVANCE in milliseconds, keeps consumers on the pin. |
| **Coordinate downstream before merge** | Reads canary results for each table that depends on an open PR, rates the impact, writes a notice for each owner, and proposes a SQL fix. | Builds each downstream table's own code on the PR's snapshot (a canary), opens the fix as a PR pinned to that snapshot, runs its gates, and refuses to merge it before the upstream change is on `main`. |

A model never approves, merges, accepts a hold or changes a verdict. Those stay with people.

## Why these two jobs

From the experiments in `experiments/` (one run per cell; see each results file for details and
limits):

- **E2, judging a foreign table from metadata.** The rules alone got 16 of 16 cases right with
  no false facts, in about 12 ms and with no tokens. An agent given the rules' verdict explained 16
  of 16 correctly. An agent working alone got 15 of 16, stated 1 false fact and raised 1 extra
  false alarm. So the rules judge, and the agent only explains.
- **FDE pilot, coordinating before merge.** Working with the producer before the change merged
  published 0 wrong row-minutes in all 8 scenarios. Where the schema did not change (amounts in
  cents, one row per event, a new currency), IceAge alone and an after-merge healer published
  between 2,350 and 11,730 wrong row-minutes. The broader hypothesis failed (3 of 7): working before
  merge kept data right but did not always shorten breakage.
- **What did not earn its place.** An agent approving PRs agreed with the ground truth 35 of 40
  times (87.5%), under the 90% we set in advance, so agent approvals remain advice only. Agents that
  drove the whole loop themselves used about 300,000 tokens per scenario; the built-in coordinator
  makes one model call per PR and lets IceAge run the canaries.

## Unlock it

An admin chooses the provider under **Settings > Agents (experimental)**, or with the API:

```bash
# Anthropic, key read from the server's environment (recommended)
curl -X PUT http://127.0.0.1:8080/api/agents/config -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"enabled": true, "provider": "anthropic", "model": "claude-opus-5-5",
       "api_key_env": "ANTHROPIC_API_KEY"}'

# A local model through Ollama (nothing leaves your network)
curl -X PUT http://127.0.0.1:8080/api/agents/config -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"enabled": true, "provider": "ollama", "model": "qwen3.5:9b",
       "request_timeout_secs": 1800}'

curl -X POST http://127.0.0.1:8080/api/agents/test -H "Authorization: Bearer $ADMIN"
```

| Setting | Meaning |
| --- | --- |
| `provider` | `anthropic`, `openai`, `ollama` (its native API), or `openai_compatible` (vLLM, LM Studio, a gateway). |
| `model` | The provider's model id. |
| `base_url` | Defaults to the provider's API (`http://127.0.0.1:11434` for `ollama`); required for `openai_compatible`. `http` or `https` only, no credentials in the URL, never a link-local or cloud-metadata address (also when written as IPv4-mapped or NAT64 IPv6), and never plain `http` to a public host when a key is sent. Checked again at every call: a host name is resolved, every address is checked, and the call connects only to those addresses. Redirects are not followed. |
| `api_key_env` | Name of an environment variable holding the key. Preferred. Only `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OLLAMA_API_KEY`, names starting with `ICEAGE_AGENT_`, or names listed in the server's `ICEAGE_AGENT_KEY_ENVS` are allowed, so this setting cannot read another secret. |
| `api_key` | A key IceAge stores in `state.db`. Never returned by the API. Send `""` to remove it. |
| `max_output_tokens` | Per call, 256 to 64,000. Default 8,000. |
| `daily_token_limit` | Input plus output tokens per UTC day across all runs; 0 means none. Default 2,000,000. Each call is checked before it is made against its largest possible cost, one call at a time, so concurrent runs cannot overrun it. A coordination records its tokens as soon as the model answers (run status `running`) and frees the call before it builds fix PRs. A failed call is still counted. |
| `request_timeout_secs` | How long one model call may run, 30 to 3,600. Default 300. |
| `ollama_think` | `ollama` only: let a thinking model reason before it answers. Default off. A model without thinking rejects `true`. |
| `skills` | Which installed skill pack each job uses. |

`ICEAGE_AGENTS=off` on the server forbids agents whatever is configured. Agent tokens can never
change this configuration.

**Local models.** Use the `ollama` provider rather than Ollama's OpenAI-compatible `/v1`
endpoint. Ollama serves a short context window by default (4,096 tokens on the machine we tested)
and cuts longer prompts without an error. Our first live coordination run went through `/v1`, lost
most of its prompt and got no usable answer. With `ollama`, IceAge asks for a context window that
fits each prompt (8,192 to 131,072 tokens). Thinking is off by default: on our machine it made one
short answer 13 times slower (25.7 s against 1.9 s), and the canary, not the model, sets each
rating's floor. On modest hardware, raise `request_timeout_secs`. A reply cut off at its length
limit is reported as cut off, never parsed as an answer.

## Use it

- **Explain a hold:** on a held watched table, **Explain this hold**, or
  `POST /api/watched-tables/{id}/explain` (`{"refresh": true}` asks again). The same question
  is answered from the saved run instead of being paid for twice.
- **Coordinate:** on an open PR whose table has downstream tables, **Check downstream before
  merge**, or `POST /api/prs/{id}/coordinate`. `GET` on the same path returns the last report.
- **Spend:** `GET /api/agents/runs` lists every call with its tokens, time and who asked.

### What coordination does, step by step

1. IceAge finds up to 5 tables that read the PR's targets (the PR's blast radius).
2. For each, it runs a canary: the table's current code on the PR's snapshot of every target it
   reads, and a control on `main`. The difference is the evidence: a failed build or gate means the table **breaks**; a
   schema or row difference means its values **change**.
3. One model call reads all canaries, the PR's text (marked as the author's claims, not
   instructions) and its diff. It rates each table and may propose replacement SQL.
4. IceAge raises any rating to the canary's floor. It keeps a proposed fix only for single-file
   SQL tables that are affected, only if the fix still reads the upstream table through the same
   `{{alias}}`, and only if it reads nothing but the table's own inputs: a fix that names another
   table, or a function that reads files or URLs, is dropped.
5. For each affected table, IceAge raises an `upstream_change` notice. The model's words in it are
   marked `[model-written, unverified]`, also in what webhooks receive. The notice holds the
   table's scheduled refreshes once the upstream change merges only when the canary found the
   table affected; a model's rating alone only warns. If the upstream PR closes without merging,
   the notice is released and an alert says so.
6. For each kept fix, it opens a PR authored by `agent:coordinate-downstream`, pinned to the
   upstream PR's snapshot and linked to the notice. The PR runs the table's gates. It cannot merge
   until the upstream change is on `main` and the PR was rebuilt on it (`update-branch`); this is
   checked inside every merge. It needs at least one approval from a person who is not an agent
   and did not ask for the coordination, whatever the guardrails say. Merging it resolves the
   notice.

## Skill packs

How a model is told to do a job comes from a skill pack: a folder with

- `skill.json`: id, version, job, what the pack is optimised for, the evidence behind it, what it
  sends to the provider, what it must never do, licence and publisher;
- `SKILL.md`: the instructions, with `name` and `description` front matter, so the same file also
  works as a skill in agent tools that read that format.

The built-in packs are in [`skills/`](../skills). Install more by pointing `ICEAGE_SKILLS_DIR` (a
path list) at folders that contain packs, and choose them per job in the settings. A pack can
change the instructions for a job. It cannot add a job, widen what is sent, or change the rules
above. A pack with the id of a built-in pack is skipped.

## What leaves IceAge

| Job | Sent to the provider |
| --- | --- |
| Explain a hold | The watched table's name and pin, the consumer contract, and the held verdicts' findings. Findings can include column minimum and maximum values. |
| Coordinate | The upstream PR's title, description and diff; for each downstream table its SQL, the columns it reads, and its canary result with up to 5 sample rows that differ. |

Use an `openai_compatible` endpoint on your own network to keep all of it in-house.

## Measured, and not yet

| | Status |
| --- | --- |
| Lock, provider choice, key handling, daily limit, cached answers | Unit and server tests (`crates/iceage-ops/src/agents.rs`, `crates/iceage-server/src/guard.rs`). |
| Fix SQL limited to the table's inputs, provider URL and key-variable rules, bounded replies | Unit tests (`crates/iceage-core/src/sql_guard.rs`, `crates/iceage-ops/src/agents.rs`). |
| Agent PR needs a person; pinned fix merges only after the upstream change; notice released when the upstream PR closes; forced scheduler runs wait | Unit tests (`crates/iceage-core/src/guardrails.rs`, `crates/iceage-cicd/src/input_pins.rs`). |
| Explain a hold against a provider | Server test with a stand-in OpenAI-compatible provider. |
| Coordinate, end to end | See [results](results/agents_live.md) for the live runs with a local model. |
| Anthropic and OpenAI endpoints | Request and reply shapes are unit-tested; not yet run against the hosted APIs in this repo. |
| Explanation quality with a hosted model | E2 measured it with Claude agents driven from outside IceAge, not through this feature. |
