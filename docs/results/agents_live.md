# Built-in agents: live runs with a local model

Measured on 23 December 2026 on one Windows workstation. This page reports every attempt,
including the ones that failed. Scripts, captured inputs and raw results are in
[`experiments/agents/`](../../experiments/agents).

## Setup

- **Data stack:** the staged stack from the FDE pilot: MinIO, the Apache Iceberg™ REST fixture
  (SQLite-backed), and LakeSail. One IceAge server runs with the scheduler scoped to the run's
  namespaces and ticks every 15 s.
- **Tables:** the producer's table `stage.payments_clean`, plus the pilot's five consumer tables
  that read it.
- **Scenario S4:** the upstream PR stores `amount` in cents. The name and type stay the same, so
  schema checks pass.
- **Scenario S1:** the upstream PR renames `amount` to `amount_usd`.
- **Model:** `qwen3.5:9b` through Ollama 0.40.25 (`provider: "ollama"`), partly on the CPU
  (34% CPU, 66% GPU). Attempts 12–19 used `qwen2.5-coder:7b`, chosen from the benchmark below
  because it proposed fixes in every S4 benchmark run.
- **One live run:** a person asks IceAge to check downstream before the upstream merges. An agent
  token tries to merge each fix PR, and so does a person before the upstream merges. Then the
  upstream merges, each fix is rebuilt on `main`, approved by two people and merged.
- **Data check:** every snapshot of every downstream table is read back to look for wrong values
  (`verify_snapshots.py`).

## What happened, attempt by attempt

| # | What we ran | Result | What we changed |
| --- | --- | --- | --- |
| 1 | S4, Ollama through its OpenAI-compatible `/v1` | Canaries rated all 5 tables `changes_values` in 62 s. Ollama's 4,096-token default cut the prompt, so the reply was cut off and was not JSON. No notices were sent. | Notices now go out from the canary's rating even when the model fails. Added the `ollama` provider, which sizes the context window to the prompt. A cut-off reply is reported as cut off. |
| 2 | S4, `ollama` provider, thinking on (Ollama's default) | The harness gave up after 300 s while the model was still thinking. No result. | Added `request_timeout_secs`. Added `ollama_think`, off by default: on this machine one short answer took 25.7 s with thinking and 1.9 s without. |
| 3–7 | S4 | The test catalog failed commits with `SQLITE_BUSY`, then kept failing until restarted. WAL mode made it worse (`SQLITE_BUSY_SNAPSHOT`). | Test infrastructure, not IceAge: the catalog now runs with one JDBC client and a busy timeout (`catalog-busy.override.yml`). |
| 8 | S4 | Full loop: see the next section. Three tables published ×100 values for a few seconds. | The scheduler now waits for the fix (see below). |
| 9 | S4 | All 5 ratings were right and 5 notices were sent, but the model proposed no fixes. The harness did not merge the upstream when there were no fixes. | The harness now always merges the upstream and then waits. |
| 10 | S4, 30 s wait after the upstream merge | No fixes proposed. No wrong snapshot, but no scheduler tick logged a decision, so this proves nothing. | The scheduler now logs the tables it keeps waiting. The wait became 90 s. |
| 11 | S4, 90 s wait | No fixes proposed. 4 scheduler ticks each logged that they kept the last good data. No downstream table got a new snapshot. The notices stayed open. | None. |
| 12 | S4 with `qwen2.5-coder:7b`, 60 s wait | 5 fix PRs, each refused for the agent (403) and before the upstream (409). During the 60 s wait no downstream table took a snapshot: the fix-PR wait held live. Then each fix was rebuilt, approved and merged. Four fixes were right. The mirror's "fix" was its original `SELECT *`, unchanged; the harness approves without reading, so the mirror published cents after the merge. The model's reasons also said values changed "by a factor of 1000"; the factor is 100. | IceAge now refuses a proposed fix that is the table's current SQL (unit-tested, not re-run live). The skill (1.0.1) tells the model not to return the current SQL and not to estimate factors. |
| 13 | S4 with `qwen2.5-coder:7b`, 90 s wait, after the first review's fixes | Coordination took 45.8 s. All 5 ratings matched the canary. 4 fixes were proposed. The mirror's "fix" was its current SQL, and IceAge refused it (first time seen live). 5 notices held, with the upstream PR recorded and the model's text marked. Each fix was refused for the agent (403) and before the upstream merged (409). After the merge, 7 scheduler ticks kept the last good data. The 4 fixes were rebuilt, approved by a person and merged, and their notices resolved. The mirror's notice stayed open, so the mirror kept its last good data. No downstream snapshot had wrong values. | None. |
| 14 | S1 (rename), same setup | 4 tables rated `breaks`, each with a fix. The mirror was rated `changes_values`, with no fix. Same refusals. 6 ticks kept the last good data. The fixes merged. No wrong snapshot. The mirror stayed held. | None. |
| 15 | S4, then the upstream PR closed without merging, 45 s wait | All 5 notices were resolved when the PR closed, each with an "Upstream change will not land" alert. Merging the 4 fixes afterwards was refused (409: pinned to a snapshot on no branch). | None. The check that an agent token cannot import GitOps config got 403 from the token's role (Engineer), not from the agent allow-list. The allow-list for an Admin-role agent token is covered by unit tests only. |
| 16 | S4, 90 s wait, after the second review's fixes | The model answered in 35.6 s with ratings that matched the canary, but proposed no fixes. 5 notices held. After the upstream merge, 6 ticks kept the last good data. No downstream table took a new snapshot. | None. |
| 17 | S1, 90 s wait, same build | The ratings were right (4 `breaks`, the mirror `changes_values`), with no fixes. 5 notices held. 6 ticks kept the last good data. No new downstream snapshot. | None. |
| 18 | S4, upstream PR closed, same build | Coordination took 57.9 s, with 4 fixes. Each fix was refused for the agent and before the upstream. After the close, all 5 notices were released with alerts, and each fix merge was refused (409). No new downstream snapshot. | None. |
| 19 | S4, 90 s wait, final build (after the third review's fixes) | Coordination took 57.2 s, with 4 fixes. IceAge refused the mirror's "fix" because it was the table's current SQL. Each fix was refused for the agent and before the upstream. After the upstream merge, 6 ticks kept the last good data. The 4 fixes were rebuilt on `main`, approved by two people and merged; their notices resolved, and their tables published the same values as before the change (correctly converted). The mirror stayed held. No snapshot had wrong values. | None. |
| capture | S4 and S1, through a recording proxy | S4: no fixes, notices open. S1: 3 fix PRs, each refused for the agent (403) and before the upstream (409), then rebuilt and merged after it. The 5 notices resolved. | None. |

## Attempt 8: the whole loop, and the gap it found

- **Coordination:** one model call, 6,207 input and 1,014 output tokens, 106.6 s.
- **Ratings:** the model rated all 5 tables `changes_values`, which matches the canary's floor and
  the pilot's pre-registered labels.
- **Fixes:** it proposed a fix for each table, dividing `amount` by 100.0.
- **Gates:** IceAge opened 5 fix PRs, authored by `agent:coordinate-downstream` and pinned to the
  upstream PR's snapshot. Their gates passed.
- **Merge refused:** an agent token's merge was refused (403). A person's merge before the upstream
  merged was refused (409, "inputs pinned to snapshots that are not on main").
- **After the upstream merged:** each fix PR was rebuilt on `main` (`update-branch`), approved by
  two people and merged within 13 s. All 5 notices resolved.

The fixes merged, but the data was not right all the time. A scheduler tick ran 4 s after the
upstream merged and rebuilt three tables whose fixes had not merged yet, using their old code on
the new input:

| Table | Rows | Wrong for | Row-minutes |
| --- | ---: | ---: | ---: |
| `mart.payments_mirror` | 476 | 1.7 s | 13.2 |
| `mart.segment_daily` | 42 | 4.0 s | 2.8 |
| `mart.usd_daily` | 14 | 6.3 s | 1.5 |

That is about 17.5 wrong row-minutes. For comparison, without coordination the pilot's three
silent changes published 2,350 to 11,730. The pilot's before-merge arm measured 0, but the pilot
sampled downstream tables every 30 seconds (`SAMPLE_MIN = 0.5` in `experiments/fde/metrics.py`),
so a window of a few seconds like these could fall between two samples. The pilot's 0 does not
rule such a window out.

**The fix (in this release).** A scheduled rebuild now waits in two cases:

1. The table has an open PR that answers upstream-change notices, and the upstream snapshot it
   was pinned to is no longer waiting on its branch.
2. The table has an unresolved upstream-change notice whose upstream snapshot is no longer on its
   branch. This covers the case where no fix was proposed.

The table keeps its last good data until the fix merges or a person resolves the notice.
Integration-triggered downstream rebuilds follow the same rule. The tick report and the server log
name each waiting table and why. Attempt 11 is the live check of case 2, and attempt 12 of case 1:
with 5 fix PRs open, no downstream table took a snapshot between the upstream merge and the fix
merges. Both cases also have a unit test
(`a_table_waits_for_its_open_fix_once_the_upstream_change_is_on_main`).

**What the wait does not cover.** Attempt 12 shows the other way wrong data gets in: a person
approves a fix that is wrong. Its mirror "fix" was the table's own SQL, unchanged, and once merged
the mirror published cents. IceAge now refuses that exact case. A fix that changes the SQL but is
still wrong (dividing by 1000, dropping a minus sign; see the benchmark) can only be caught by the
person who reviews the PR.

## What the runs show about the model

- **Ratings:** in every complete answer (attempts 8–19 and both captures), the model's rating
  matched the canary's floor for every table. IceAge would have raised a lower rating anyway.
- **Fixes vary from run to run.** With `qwen3.5:9b`, the live model proposed fixes in 1 of 5
  complete S4 answers, and 3 fixes on S1. With `qwen2.5-coder:7b` (attempts 12–19), it proposed
  fixes in 4 of 5 S4 runs and 1 of 2 S1 runs. Do not count on a fix being proposed. The notice and the
  scheduler's wait do not depend on one.
- **Time:** a coordination call took 74–111 s with `qwen3.5:9b` and 34.6–57.9 s with
  `qwen2.5-coder:7b` (attempts 13–19) on this hardware, with model load included.
  Canaries for 5 tables took about 60 s before it.

## Benchmark: which models can do the job

`experiments/agents/bench.py` replays the exact input IceAge sent in the live captures, with
IceAge's own Ollama options (a context of about 20,000 tokens, thinking off), and scores each answer
without judgement:

- **JSON:** the reply parses into the skill's JSON object, with the same extraction IceAge uses.
- **Ratings at the floor:** each table's rating equals the least impact its canary showed. A
  rating below the floor would be raised by IceAge, so it costs nothing, but it shows the model
  misread the evidence. A table the model left without a rating counts as not at the floor.
- **Fixes:** each proposed SQL is run in Sail on the upstream PR's snapshot. It is correct only if
  it returns the same columns and rows, money rounded to cents, as the table's original SQL on the
  snapshot before the change.

Hardware: one RTX 3070 with 8 GB. At this context size several models did not fit and ran partly
on the CPU (from `ollama ps` during the runs): `granite4.1:3b` 15%, `qwen3:1.7b` 21%, `qwen2.5-coder:7b` 23%,
`qwen3.5:9b` 34%, `phi4-mini` 41%, `qwen3:4b` 44% and `qwen3:8b` 54%. `gemma3:4b` and
`lfm2.5:8b` ran fully on the GPU. Times are for this machine only.

**S4: amounts silently become cents** (5 tables, every floor `changes_values`, 3 runs per model)

| Model | Size | JSON | Ratings at floor | Below floor | Runs with a fix | Fixes correct | Fixes wrong | Median time | Median output tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `qwen2.5-coder:7b` | 4.7 GB | 3/3 | 15/15 | 0 | 3/3 | 9/15 | 6 | 36.5 s | 814 |
| `granite4.1:3b` | 2.1 GB | 3/3 | 15/15 | 0 | 2/3 | 8/10 | 2 | 16.2 s | 837 |
| `qwen3.5:9b` | 6.6 GB | 3/3 | 15/15 | 0 | 1/3 | 3/4 | 1 | 86.7 s | 912 |
| `qwen3:1.7b` | 1.4 GB | 3/3 | 15/15 | 0 | 3/3 | 0/15 | 15 | 18.0 s | 871 |
| `lfm2.5:8b` | 5.2 GB | 3/3 | 15/15 | 0 | 0/3 | 0/0 | 0 | 19.6 s | 3238 |
| `qwen3:8b` | 5.2 GB | 3/3 | 15/15 | 0 | 3/3 | 0/15 | 15 | 133.3 s | 956 |
| `gemma3:4b` | 3.4 GB | 3/3 | 9/15 | 0 | 3/3 | 0/9 | 9 | 9.0 s | 807 |
| `phi4-mini` | 2.5 GB | 3/3 | 5/15 | 0 | 0/3 | 0/0 | 0 | 43.8 s | 779 |
| `llama3.2:3b` | 2.0 GB | 3/3 | 4/15 | 0 | 1/3 | 0/4 | 4 | 153.7 s | 3695 |
| `qwen3:4b` | 2.5 GB | 0/3 | 0/15 | 0 | 0/3 | 0/0 | 0 | 743.3 s | 8569 |

The first scoring of this run was wrong, and we caught it. The Spark session closed during the
12-minute `qwen3:4b` answers, so every later fix was scored "does not run". The fixes were scored
again in a new session (`bench.py --rescore`), and the table above is the rescored one. The
fixes still scored wrong are real mistakes:

- `qwen3:8b` and `qwen3:1.7b` mostly sent the original SQL back unchanged.
- `qwen2.5-coder:7b` sometimes divided by 1000, or left the mirror as `SELECT *`.
- `qwen3.5:9b` once dropped the minus sign of `refunded`.
- `gemma3:4b` proposed fixes that changed values or columns.

**S1: a column is renamed** (5 tables, floors `breaks` except the mirror, 3 runs per model; only
the six models that gave usable S4 answers)

| Model | Size | JSON | Ratings at floor | Below floor | Runs with a fix | Fixes correct | Fixes wrong | Median time | Median output tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `qwen3.5:9b` | 6.6 GB | 3/3 | 15/15 | 0 | 3/3 | 12/14 | 2 | 98.5 s | 1106 |
| `granite4.1:3b` | 2.1 GB | 3/3 | 15/15 | 0 | 3/3 | 8/14 | 6 | 43.4 s | 844 |
| `qwen3:1.7b` | 1.4 GB | 3/3 | 15/15 | 0 | 3/3 | 3/15 | 12 | 16.2 s | 855 |
| `gemma3:4b` | 3.4 GB | 3/3 | 13/15 | 0 | 3/3 | 1/11 | 10 | 13.6 s | 1160 |
| `lfm2.5:8b` | 5.2 GB | 2/3 | 8/15 | 2 | 1/3 | 1/3 | 2 | 37.9 s | 7510 |
| `qwen2.5-coder:7b` | 4.7 GB | 3/3 | 15/15 | 0 | 2/3 | 0/2 | 2 | 25.2 s | 589 |

**What this means for choosing a model**

- **Ratings are easy; fixes are not.** Four models put every table at the canary's floor in both
  scenarios, the smallest being `qwen3:1.7b` (1.4 GB). No model wrote correct fixes reliably.
- **Lightest model that does the whole job reasonably:** `granite4.1:3b` (2.1 GB). Every rating at
  the floor in all 6 runs, 16 of 24 proposed fixes correct, 16 s (S4) and 43 s (S1) median.
- **Most accurate fixes:** `qwen3.5:9b` (6.6 GB). 15 of 18 proposed fixes correct, but 2 to 5
  times slower, and on S4 it proposed fixes in only 1 of 3 runs, as in the live runs.
- **Not usable for this job on this hardware:** `qwen3:4b` (no JSON in 12-minute answers),
  `phi4-mini` and `llama3.2:3b` (left most tables without a rating), and `qwen3:8b` (slow, and
  its 15 S4 fixes were the original SQL, none converting cents).
- **A wrong fix is not wrong data.** Every fix is a PR. It is built, shown with its diff, and
  merged only after a person approves, so a person must check it. The benchmark shows why that
  rule stays: even the best model was wrong on 1 fix in 6.
- **An idea, not built:** when a table's output should not change, IceAge could run each proposed
  fix as a canary and compare it with the table's output on the control snapshot, the same check
  this benchmark makes, and show the result on the PR before a person approves.

Three runs per model and scenario is a small sample. These numbers rank the models on this input;
they do not predict accuracy on other tables.

## Not measured yet

- Hosted Anthropic and OpenAI endpoints: wired and unit-tested, not run here.
- Explain-a-hold with a live model.
- Scenarios other than S4 and S1, and more than one run per live configuration.
