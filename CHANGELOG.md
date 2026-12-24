# Changelog

## Unreleased (0.2.0 preview)

This work comes from two staged experiments, the FDE pilot (`experiments/fde/`) and E2, a watcher that judges a foreign table from metadata alone (`experiments/meta/`). Their results, including the hypotheses that failed, are in each folder's `RESULTS*.md`.

### Added

- **Watched tables** ([docs/WATCHED_TABLES.md](docs/WATCHED_TABLES.md)). Register an Iceberg table you do not own (`POST /api/watched-tables`, or `POST /api/catalogs/{id}/watch-only` for a read-only catalog). On each new snapshot, rules read the snapshot summary and the column statistics of the files it added, and pass or hold it. A hold keeps readers on the last snapshot a person accepted (`POST /api/watched-tables/{id}/accept`). No data files are read. In E2 the rules matched 16 of 16 pre-registered cases, with a median verdict time of 12 ms.
- **Pinned views and pinned builds.** A view can read a watched table at its pinned snapshot, and IceAge-built tables that read a watched table read the pin. Only a person can move a pin; agent tokens are refused.
- **Downstream canary.** `POST /api/catalogs/{id}/tables/{fqn}/canary` builds a table's own signed code on a given upstream snapshot and on a control, runs its gates without failing, and returns the schema and row differences.
- **Pinned check-ins and upstream-change notices.** A check-in can pin its inputs to an upstream PR's snapshot (`input_pins`) and name the notices it fixes (`fixes_notices`). A pinned PR cannot merge until that snapshot is on `main`. Then `update-branch` rebuilds it. The PR shows whether each pinned snapshot is waiting on a branch, merged, orphaned or expired. Notices (`upstream_change` alerts) resolve when the fixing PR merges.
- **Agent identity.** Tokens can be marked as agents and given scopes. An agent token may do only the writes on an allow-list (`AGENT_ALLOWED_WRITES`: check-ins, canaries, SQL previews, opening, editing its own, approving, rechecking and updating PRs, notices, watch checks and the two agent jobs), whatever its role; every other write, including any route added later, is refused. Agent approvals must carry a written assessment. The guardrail `require_human_approvals` makes sure a person approves, and a PR an agent wrote always needs one approval from a person who did not ask for it, whatever the guardrails say.
- **Built-in agents, experimental** ([docs/AGENTS.md](docs/AGENTS.md)). Locked until an admin chooses a provider (Anthropic, OpenAI, Ollama or any OpenAI-compatible endpoint) and gives a key, by environment variable or stored. They do two jobs: explain a hold (`POST /api/watched-tables/{id}/explain`) and coordinate downstream tables before an upstream PR merges (`POST /api/prs/{id}/coordinate`). The model never decides: the rules' verdict stands, and a canary sets the lowest rating the model may give. Fix PRs need a person's approval, and a proposed fix that is the table's current SQL is refused. Every call is recorded with its tokens (`GET /api/agents/runs`) and counted against a daily limit. Caches avoid paying twice. `ICEAGE_AGENTS=off` forbids agents.
- **Skill packs.** Each job's instructions come from a pack (`skill.json` and `SKILL.md`). Built-in packs are in `skills/`. More can be installed with `ICEAGE_SKILLS_DIR`. A pack can change instructions, never what IceAge allows.
- `ICEAGE_SCHEDULER_NAMESPACES` limits the scheduler and health checks to some namespaces, so two IceAge instances can share a catalog.
- PR code diffs show bundled `.md` files, such as a table's `AGENTS.md` contract.

### Safety fixes from the pre-merge review

An independent review of this preview before merge found ways the new features could publish wrong data or be misused. All are fixed, each with a test:

- **Agent-written PRs need a person.** Rule `agent_pr_human_approval`: a PR by an `agent:` author needs an approval from a non-agent token that is neither its author nor the person who asked for it, even when the guardrails ask for no approvals.
- **Agent tokens use an allow-list.** The old deny-list missed GitOps import and other admin routes.
- **Proposed fix SQL may read only the table's own inputs.** The check is scope-aware: a CTE named like a real table, a reference to an outer CTE, a forward reference and a quoted name are all caught. File- and URL-reading functions are refused.
- **A pinned fix cannot merge early by any path.** The rule is checked inside `merge_pr`, not only in the HTTP handler, and it needs the snapshot the PR was built on to be on `main` and to include the pinned upstream snapshot. Pins survive `update-branch`, and are recorded under the branch before the PR is opened.
- **Notices.** A notice holds a table only when IceAge's canary found it affected; a model's rating alone, or a notice posted to `/api/notices`, only warns. A notice is released, with an alert, when its upstream PR closes without merging. A PR may answer only open notices about its own tables in its own catalog. Model-written text is marked `[model-written, unverified]`.
- **Waiting happens under the table lock, for every run.** The scheduler and integration rebuilds pin their inputs and check for a pending fix after taking the lock, build on exactly those pins, and forced runs wait too. Integration rebuilds now also stop at the schema gate.
- **The watched-table judge holds what it cannot account for.** A `replace` must match the files it removed (rows, null counts, bounds); added delete files are F2; an unknown operation, or manifest entries that are not this snapshot's own added or removed data files, are blind (F9). A missing null count is blind instead of read as zero. Contracts with empty, inverted or non-finite ranges, or on the wrong column types, are refused.
- **Accepting and deleting watches.** Accept names a judged snapshot and keeps later holds; deleting a watch needs an Approver who is not an agent. Checks, accepts and deletes take a per-watch lock.
- **Model calls.** One call at a time per server, checked against the daily limit before it is made; failed calls are counted. Provider URLs and key variables are restricted, redirects are not followed, replies are capped at 4 MiB, and error bodies are not stored.
- **Alert deduplication** and notice lookups read all matching alerts, not the newest 200.
- The canary route needs an Engineer (it runs a table's code); it was open to Viewers.

A second independent review of those fixes found more. Also fixed, each with a test:

- **Landed means on `main`.** Whether an upstream change has landed is decided by where its snapshot is, not by the PR's status alone. A notice is released when its PR closes only if the snapshot is not on `main`.
- **`TABLE x` is refused in fix SQL.** `TABLE hr.payroll`, alone, in a CTE or after `UNION`, read a table outside the inputs.
- **No check-in to `main`.** A check-in with `open_pr: false` and `branch_name: "main"` wrote to `main` without review. Caller-given branch names may not be `main` or start with `pr_`, `try_`, `sched_`, `integ_` or `canary_` (any letter case), opening a PR on `main` is refused, and agent tokens must open a PR to check in.
- **Agents act as `agent:<name>`.** Every PR an agent token opens, and every approval it gives, is recorded under that name, so the rule that an agent's PR needs a person applies to all of them, and a person who shares the agent's name is never counted as the agent. Agents cannot close other people's PRs.
- **A fix PR holds a table only for a notice that holds.**
- **No stale pins or requesters.** Pins and the requester recorded under a branch before a PR opens are removed when opening fails.
- **A forced rebuild after a fix merge is not lost** when that run is skipped; it is used up only when the run goes ahead.
- **The schema check fails closed.** A rebuild whose schemas cannot be read is not published and is tried again next tick.
- **Model providers.** Metadata addresses written as IPv4-mapped or NAT64 IPv6, `fd00:ec2::254`, 100.100.100.200 and 168.63.129.16 are refused; a host name is resolved and checked at every call, and the call connects only to the checked addresses.
- **The call slot is freed before fix PRs build.** A coordination records its tokens as soon as the model answers (run status `running`), so other agent calls do not wait minutes for its builds.
- **Scale.** The scheduler reads only one catalog's open PRs, alert deduplication only the open alerts about the same table, and watched tables all their open holds with no 10,000-row limit. Fix notices named at check-in are looked up by id.
- **`hold_replace`.** A `replace` that keeps totals, null counts and bounds cannot be proven unchanged from metadata; its note now says so, and the new contract option `hold_replace` holds every `replace` for a person instead.

A third independent review, of the fixes above, found more. Also fixed, each with a test:

- **An integration rebuild cannot overwrite a fix that merged while it waited.** A downstream rebuild read the table's code before taking the table lock. If a fix merged in between, the rebuild published the old code's output over it. It now skips a table whose `main` moved, or that was held, while it waited for the lock.
- **Naming a notice cannot freeze a table.** A PR built on `main` (no pins) that names a notice held the table even while the upstream change was still pending. It now holds only once that change has landed.
- **Rebuilding an upstream PR does not freeze its downstream tables.** `update-branch` on the upstream PR leaves the snapshot a notice recorded on no branch, which read as landed. While the PR is open, its current head decides. Coordinating the same PR again replaces the older notice about each table instead of adding a second one.
- **A schema change needs a person's approval.** Under `schema_change_policy: require_approval`, an agent's approval no longer counts. Approver names are compared without letter case, so "Bob" and "bob" are one approval.
- **Closing and merging the same PR cannot interleave.** Closing a PR takes the same table lock as merging it.
- **Agent runs.** A coordination whose request ends early (an error, or the client disconnecting) is recorded as an error instead of staying `running`. A run that cannot be recorded fails the request, so its tokens cannot escape the daily limit. The requester of an agent's PR is read strictly: a read error stops the evaluation instead of letting the requester's approval count. A call that may have reached the provider and then failed or timed out is counted at its full output budget.
- **Provider addresses.** IPv4-compatible (`::a.b.c.d`), 6to4 (`2002::/16`) and local-use NAT64 (`64:ff9b:1::/48`) forms of metadata addresses are refused too.

### Changed

- A scheduled rebuild whose schema differs from `main` is held for review instead of fast-forwarding, unless the table's schema policy is `allow`. Merging a reviewed PR releases the hold.
- Merging a fix for a table whose last scheduled run failed forces its next run.
- A declared type change that Iceberg cannot apply in place is refused before anything is written. It used to be dropped silently.
- **Downstream tables wait for their fix.** A scheduled rebuild, or an integration-triggered one, now waits when the upstream change a table was warned about has reached the upstream's `main` but the table's fix has not merged yet. This covers two cases: the table has an open PR that fixes upstream-change notices, or it has an unresolved upstream-change notice. The table keeps its last good data until the fix merges or a person resolves the notice. The scheduler's tick report lists these tables in `skipped_waiting_upstream`. This closes a gap found in a live run: between the upstream merge and the fix merge, three tables were rebuilt with wrong values for 1.7 to 6.3 seconds ([docs/results/agents_live.md](docs/results/agents_live.md)).
- Agent settings gain `request_timeout_secs` (default 300, range 30 to 3600) and `ollama_think` (default off). With thinking on, one short answer from `qwen3.5:9b` took 25.7 s instead of 1.9 s.

## 0.1.3 - 2026-12-21

Fixes for the bugs found in the v0.1.2 code review, plus a few found while testing this release. Upgrade if you run an earlier version; several are security fixes.

### Security

- **Staged inputs and code are no longer readable by other local users.** The per-run staging folder for exec bundles, and the WASM input folder, were created with the process umask (usually 0755), so on a shared host other users could list and read the staged table data and bundle code. Both are now 0700; only the folders mounted into the container are opened up for the container user.
- **GitOps export no longer writes webhook URL secrets.** A webhook `url` with any path, query, fragment or userinfo (Slack, Teams and Discord keep their secret in the path) is exported as `${ICEAGE_SECRET_WEBHOOK_<NAME>_URL}`; only a bare `scheme://host[:port]` is written as is. Import restores the URL from that variable, and accepts a placeholder in a webhook `url` only as the whole value.
- **The storage router no longer reads or writes the server's own files for `file://` URIs.** With no
  storage route configured, any `file://` URI, including a table location, manifest path or
  statistics path taken from catalog metadata, resolved to the server's filesystem rooted at `/`.
  Now an unrouted `file://` URI is refused with an error that says how to configure a route. **Upgrading:**
  if you keep a warehouse on local disk, add a storage route with provider `local` and a `file://`
  prefix, for example prefix `file:///data/warehouse` and config `{"root_path": "/data/warehouse"}`
  (`root_path` defaults to the prefix path). Access is confined to that root: `..` segments and
  symlinks that lead outside it are refused. `memory://` is unchanged.
- `/api/webhooks` responses show a webhook URL only as scheme, host and port plus `/…#fp=<8 hex>`, a fingerprint of the stored URL, for every role. Slack and Teams webhooks keep their secret in the path, so the path, query and any userinfo are hidden. The stored URL is unchanged, and submitting the masked URL back on edit keeps the stored one.
- In `dev_header` mode the API refuses requests whose `Host` is not a loopback name, an IP address, or listed in the new `ICEAGE_DEV_ALLOWED_HOSTS` (403 `HOST_REFUSED`), also with `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` as in the quickstart container. This closes a DNS-rebinding path that passed the same-origin check and ran writes as the local admin.
- **Asset health no longer scores an unreachable catalog as healthy, and one bad table no longer aborts the run.** If listing a catalog's namespaces fails, the health result now has status `unreachable` with the redacted error, no score, and one deduplicated critical alert (`health_catalog_unreachable:<catalog>`), which is resolved automatically the next time the catalog answers. The API returns `overall_score: null` and the UI shows "unreachable". A table that fails to load or evaluate is reported in `errors` (status `partial`) and the run continues with the other tables; a table dropped mid-run (404) is skipped. Failures to raise health alerts are now logged instead of ignored.
- **One health alert per asset, however the score moves.** The "Asset health degraded" alert used to carry the score in its title, and open alerts were matched by title, so every score change opened another alert and sent another webhook. It is now matched by asset (`health_degraded:<asset>`), with the score in the details. A repeat at the same severity updates the open alert quietly. A rise in severity (warning to critical) updates it and sends one new notification.
- **Asset health no longer counts Iceberg tags as stale branches.** Tags such as release markers are long-lived by design. Before, a tag older than the branch age limit lowered the maintenance score and raised a stale-branch alert. Only refs of type `branch` (or with no type) are checked now.
- With `--api-url`, the CLI now percent-encodes catalog, table, PR, channel, consumer and other ids and query values in request URLs. An id containing `/`, `?`, `#`, `%` or a space used to produce a wrong request.
- `read_count_24h` on channel consumers is now a rolling 24-hour count, kept in hourly buckets (new table `channel_consumer_read_buckets`, created on open for existing databases). It used to only grow, so it showed lifetime reads. After upgrade, existing consumers show 0 until new reads arrive; `read_count_total` is unchanged.
- The multi-statement SQL guard now ends a `--` comment at `\r` as Spark does, follows nested `/* */` comments, and honours `\"` in double-quoted strings, so a `;` hidden by a lexer mismatch is refused. `sql_assert` gates run through the same guard and are refused when they contain an unquoted `;`.
- With `--api-url` set, `diff`, `run`, `pr ab`, `pr open --bundle`, `guardrails check` and `hooks test` now exit non-zero with an error. They used to run silently against the local state database and key, bypassing the server's access control.
- **GitOps import resolves secret placeholders only in secret fields.** `${ICEAGE_SECRET_*}` was
  substituted from the server environment in any field, so an admin-submitted bundle could copy an
  environment secret into a route endpoint or webhook URL. Placeholders are now honoured only in
  `credentials_json`, `auth_config_json`, webhook `secret` and secret-named keys of `config_json`.
  Placeholders inside `config_json` strings are accepted only where export would have put one (URI
  password, Bearer token, whole-value PAT or `whsec_`). Anywhere else the plan and the import fail
  with the field path before anything is written.
- **GitOps export no longer blanks raw PAT, `whsec_` and PEM values in non-secret keys.** The
  placeholder was expanded as a regex replacement template and came out empty.

### Fixed

- A native write (an integration run, a check-in, a backport) whose branch name is the name of an existing tag is now refused with a conflict. Before, the commit turned the tag into a branch and moved it to the new snapshot, so a release tag could silently change.
- The in-browser playground now applies the server's rule for closing PRs: an Engineer may close or reject only PRs they opened (403 `FORBIDDEN`, recorded as a denial), Approver and Admin may close any, and closing a PR that is already closed or rejected is refused with 409. Before, the playground let an Engineer close anyone's PR.
- The `block_breaking` schema policy now follows the Iceberg spec's type promotions for format v2: `int` to `long`, `float` to `double`, and `decimal(P,S)` to a wider `decimal(P',S)` with the same scale are non-breaking. Before, `date` to `timestamp`, `date` to `timestamptz` and `timestamp` to `timestamptz` were let through (none is a valid v2 promotion) and decimal widening was blocked.
- A column that a transform stopped writing and later writes again now gets a new field id. Before, it got its old id back, so data files written before the column was dropped showed their old values again. Field ids are now reused by name only from the current schema and from schemas added after it (for branch writes), as the Iceberg spec's schema evolution rules require.
- Native writes now fail, naming the column, when a value does not fit the table's column type (for example an int64 that overflows an int, or text going into a long). Before, such values were stored as NULL.
- Native writes to a table with a struct, list or map column (at any depth) are now refused with `UNSUPPORTED_TABLE` before anything is written. Before, a string was written under the nested column's field id, which no engine could read.
- Reading a position delete file with a NULL `file_path` or `pos`, or a `pos` that does not fit int64, is now an error. Before, such rows were skipped or cast to NULL.
- Attaching code to a snapshot no longer drops the statistics already on it. Other engines' blobs are copied byte-for-byte, including ones IceAge cannot decode (for example `lz4`). If the existing statistics file cannot be read, attaching fails naming the file and nothing is replaced. A statistics file that no longer exists is skipped with a warning.
- Tables in a multi-level namespace (`a.b.t`) now reach the catalog as namespace `[a, b]`, with the levels joined by `%1F` in the URL path as the Iceberg REST spec says (or the catalog's advertised `namespace-separator`). Before, IceAge sent the single level `"a.b"`. Reserved characters in a namespace level or table name are percent-encoded.
- Creating a branch or tag, and syncing the table schema to `main` after a Spark Connect rollback, now send commit requirements. A branch or tag that already exists (or appears concurrently) is no longer re-pointed: the commit fails with a conflict. A schema change committed while the sync runs is no longer reverted.
- **"Update branch" now clears the branch-age guardrail.** Branch age is measured from when the
  branch was last built (stored as `branch_built_at` in the PR's diff summary), not from when the PR
  was created, in open, approve, update and merge. Before, a PR older than `max_branch_age_hours`
  could never merge, even right after an update. Rows stored without a build time fall back to
  their creation time.
- **A pull request with failing or running workflows can no longer be merged.** `merge_pr` now
  refuses when the latest run of any `pull_request` workflow failed or has not finished, and names
  the workflows. Before, it only checked that the PR was open and re-evaluated guardrails, so a PR
  shown as `CHECKS_FAILING` could still merge. PRs with no `pull_request` workflows merge as before.
  There is no override for this.
- **Pull request writes no longer overwrite newer state.** Approving, closing, refreshing (the
  `OUT_OF_DATE` check on `GET /api/prs`) and updating a PR branch now write only if the PR is still
  as they read it. A read could turn a just-merged PR back into `OUT_OF_DATE`, after which it could
  merge a second time. A stale writer now gets a conflict error, or the stored PR, instead.
  Updating a branch also re-checks that the PR is still open once it holds the table lock. Closing or rejecting a PR that is already closed, rejected or merged is refused.
- Container-isolated exec bundles now run as an unprivileged user (`--user 65534:65534` by default, configurable with `ICEAGE_CONTAINER_USER`) instead of the image's default root user. `HOME` is `/tmp`, and on unix the mounted input and code directories (not their private parent) are made world-readable so the unprivileged uid can read them.
- The JSONL output protocol no longer wraps out-of-range int32 values or turns bad boolean, date and timestamp values into 0, false or 1970-01-01. Such values now fail the run with an error naming the column, row and value.
- Exec bundle output is now read as the child runs. A bundle that writes more than 64 MiB to stdout is killed at once and fails with an output-limit error, instead of being buffered in host memory until the timeout. Stderr is capped at 1 MiB and the rest is discarded without failing the run.
- A container run that is cancelled (client disconnect, aborted task, server shutdown) now removes its container instead of leaving it running. Containers carry `iceage.managed` and `iceage.deadline` labels, and the server removes labelled containers past their deadline at start-up and, at most once a minute, before a container run.
- **WASM bundles now have a wall-clock limit.** Fuel only counted instructions, so a guest sleeping
  in WASI `poll_oneoff` could hang the build forever. Runs now stop at the transform timeout
  (`timeout_secs`, default 30 s) with an error naming the bundle and the limit, and `poll_oneoff`
  returns `ENOSYS` to guests.
- **WASM memory and table caps now apply to the whole module.** The 512 MiB and 100,000-element
  caps were checked per memory and per table, so a multi-memory module could commit several times
  the cap. Growth is now summed across the store and refused with an error naming the cap, and
  multi-memory is turned off. WASI plugins in `iceage-ops` now share the same limiter, plus a
  wall-clock limit (the plugin timeout) and the `poll_oneoff` denial; before, they had only fuel.
- A plugin gate now passes only when the plugin returns `status: "passed"`. A missing or unknown status, a malformed result or checks list, or any failed check now fails the gate with the reason in the plugin logs. Before, a missing status counted as passed.
- A storage route prefix now matches only on a path boundary. A route for `s3://bucket` used to also
  match `s3://bucket-other/...` and hand that bucket the first route's credentials and endpoint.
- **A signed bundle copied from another table is no longer shown as verified code.** The commit
  DAG, the asset tree and the lineage view marked any validly signed bundle `SIGNED_VERIFIED`, even
  when its manifest targets a different table. They now report `TARGET_MISMATCH` (a warning in the
  UI), and the DAG no longer previews the bundle's first output when none targets the table.
- The Postgres and MySQL integration builders now quote and percent-encode the user, password, host and database they put in a connection string. A password containing a space, quote, backslash, `@`, `#`, `/`, `:`, `?` or `%` no longer breaks the connection or changes the host or parameters it points to.
- `POST /api/auth/tokens` returns 400 `INVALID_INPUT` when `expires_in_days` is outside 1 to 3650, instead of panicking on an overflowing value.
- An Engineer can now close or reject only the pull requests they opened; closing someone else's PR returns 403 `FORBIDDEN`. Approvers and Admins can still close or reject any PR.

## 0.1.2 - 2026-12-21

Fixes only; no new features. If you run 0.1.1 or 0.1.0, upgrade. This release closes the role and
audit gaps described in the v0.1.1 security notice. Native reads and writes now handle partitioned
tables and position deletes. A write or revert that would overwrite another engine's newer commit
is refused or retried instead.

### Security

- **Every state-changing API route now has a minimum role.** Before, any valid token, including a
  Viewer's, could create and delete catalogs, add storage routes, register webhooks (including on
  every event), run plugins, trigger workflows and open PRs from git. One middleware now checks a
  route table (`crates/iceage-server/src/guard.rs`, listed in `docs/SECURITY.md`) and refuses any
  state-changing route that is not in it. Catalogs, storage routes, webhooks, plugins, workflow
  definitions, git repos, integrations, the demo seeder and the existing key, guardrail, hook,
  token and GitOps-import routes need Admin; opening and updating PRs, triggering workflows and
  running integrations need Engineer; approving, merging, reverting and dropping branches need
  Approver. A test fails if a new route has no policy. **Upgrading:** tokens with the Viewer or
  Engineer role that were used for these settings now get 403; use an Admin token.
- **Every state-changing call is audited, including refusals.** About 25 routes (catalogs, storage
  routes, webhooks, git repos, workflows, plugins, integrations, migrations, alerts, channel
  heartbeats, PR open from git) wrote no audit event. Each now records `SUCCESS`, `FAILED` or
  `DENIED` with the reason, and role refusals on every route are recorded as `DENIED`. Request
  bodies are stored with secrets replaced by `***`.
- **`POST /api/git-repos/{id}/open-pr` takes the author from the token.** It accepted `author` from
  the request body (or the git commit), so a caller could open a PR under another name and then
  approve it, getting round `require_independent_approver`. It now records the caller, refuses a
  different `author`, needs Engineer, and is audited.
- **Repeated guard refusals are coalesced in the audit log**: one event per caller, method, route
  and code per minute, with the number of refusals in between recorded on the next event.
- **`iceage pr open` and `pr ab` no longer send a default author (`cli-user`).** With `--api-url`
  the server records the token's identity (`pr open --from-git` would otherwise get 403); locally
  the author defaults to the OS user.
- **Local `iceage pr approve` refuses the PR's author and is audited.** Without `--api-url` the CLI
  writes `state.db` directly; it now records an audit event (`local_cli`, with the OS user) for the
  approval or refusal, and defaults the approver to the OS user instead of `cli-reviewer`. With
  `--api-url` it no longer sends a default approver name, so the server records the token's
  identity (the old default made token-authenticated approvals fail).
- **The drop-branch endpoint refuses tags.** It refused only `main`, so it could delete a tag. It
  now reads the ref's type from the catalog first and refuses tags with 409, with or without a
  Spark Connect engine, and the REST drop asserts the ref's snapshot.
- **SQL preview accepts only one read-only query, and is audited.** It checked only the first
  word, so `WITH … INSERT …` (also with a backslash-escaped quote such as `'\''`) could write to
  `main` through the Spark Connect engine with any token. A query must now pass three layers
  (`iceage_core::sql_guard`): no comments (`--`, `/*`, `*/` anywhere, `#` outside strings), closed
  literals read with Spark's quoting rules and a first token of `SELECT`, `WITH`, `VALUES` or `(`;
  no Spark, Delta or Iceberg statement verb anywhere in the text (`INSERT`, `REPLACE`, `SET`,
  `USE`, `ADD`, `LOAD`, `COMMENT` and more, listed in `docs/SECURITY.md`); and it must parse as a
  single query with no statement nested in it. Anything else, including text that does not parse,
  `SHOW`, `DESCRIBE` and `EXPLAIN`, is refused before it reaches the engine. Harmless queries that
  use one of those words (the `replace()` function, a column named `comment`) are refused too.
  Engine functions with side effects cannot be blocked by a text check. Every call is audited with
  a hash and prefix of the SQL.
- **A long SQL preview cannot crash the server.** The parser builds `a + b + …` and `UNION ALL`
  chains as trees with no depth limit, and a 100,000-term chain overflowed a 2 MiB stack, which
  aborts the process. The preview now refuses more than 64 KiB of text or 3,000 tokens before
  parsing, keeps the parser's recursion limit of 50, and parses on its own thread with an 8 MiB
  stack. A query at the token cap parses on a 2 MiB stack in a debug build.
- **No cross-origin access by default.** The API used permissive CORS, and in `dev_header` mode a
  page on any site could send requests to `127.0.0.1:18095` that ran as the local admin. CORS now
  allows no other origin unless `ICEAGE_CORS_ALLOWED_ORIGINS` lists it, and a state-changing
  request whose `Origin` is not the server's own (or listed) is refused and audited. **Upgrading:**
  a UI served from another origin (including the Vite dev server) needs that variable.

- **The server no longer runs `exec` scripts as its own subprocess unless asked.** `iceage serve`
  used to enable the host-subprocess fallback by itself whenever Docker was unavailable, so a
  Python, Node or Bash transform ran as the IceAge process, with access to its state database and
  signing keys. The fallback now needs `ICEAGE_POLYGLOT_SANDBOX=dev_fallback`; without it such runs
  fail with `SandboxUnavailable`. **Upgrading:** the Docker Compose files already set it. If you
  run `iceage serve` or local CLI builds without Docker, set it for local evaluation only, or make
  Docker available.

### Fixed

- **Native reads ignored delete files.** On merge-on-read tables, IceAge's own Iceberg reader
  (previews, row counts, `exec`/`wasm` inputs, native gates and row diffs) returned rows that
  position deletes had removed, so a pass-through PR reported "no change" and its merge put the
  deleted rows back on `main`. Position delete files are now applied. Snapshots with equality
  deletes, deletion vectors or non-Parquet files, and tables in format v3 or later, are refused with
  `422 UNSUPPORTED_TABLE` and a message saying what to do, instead of being read wrong. The table
  detail returns the read error in `preview_error` (shown in the UI) instead of a silent empty
  preview. The reader opens delete manifests first and data manifests lazily, so a limited preview
  stops early and only the delete files that apply to the data files read are loaded.
- **Row counts with delete files.** Row counts taken from snapshot summaries (branch summaries, the
  catalog tree, the health check's row-count anomaly) are now `total-records` only when the summary
  records `total-delete-files` as 0, and empty (unknown) otherwise, instead of `total-records` minus
  `total-position-deletes`, which is wrong after compaction leaves dangling position deletes. A
  summary without delete totals proves nothing: Spark and PyIceberg carry totals forward only when
  the parent had them, so a merge-on-read delete on top of a snapshot IceAge 0.1.1 wrote has none.
  The row-delta guardrail of PRs, scheduled rebuilds and integration-triggered rebuilds now gets an
  exact base count (summary, else manifests and position deletes, else `COUNT(*)` on LakeSail);
  when the rows cannot be counted, the PR or scheduled run fails with the reason, and an
  integration skips that downstream view with an alert, instead of skipping the guardrail.
- **Native writes to partitioned tables wrote no partition values.** The native writer recorded
  spec id 0 and an empty partition tuple, so after a merge PyIceberg (`IndexError`) and LakeSail
  ("Missing Iceberg partition value") failed on partition-filtered reads. It now writes one file
  per partition with the table's default spec id and tuple for `identity`, `year`, `month`, `day`,
  `hour`, `bucket[N]`, `truncate[W]` and `void`, and refuses other transforms, unsupported source
  types, format v1 tables (it writes v2 metadata) and format v3 tables before changing anything
  (schema, files or refs) on every write path: PR and scheduled builds, LTS channel backports and
  integrations. Snapshots that IceAge 0.1.1
  already merged onto partitioned tables keep spec id 0 and an empty partition tuple until the
  table's data is rewritten.
- **Native commits did not assert the branch they replaced.** The native writer committed with no
  requirements, so a concurrent commit to the same branch could be overwritten. It now sends
  `assert-ref-snapshot-id` (no snapshot id when the branch is new) and `assert-table-uuid`.
- **Native reads matched Parquet columns by name.** After a rename, or a drop and re-add under the
  same name, IceAge could read the wrong column's values. Columns are now matched by Iceberg field
  id; files without field ids are matched by name only when the schema history has no rename or
  re-add of that name, and refused otherwise. A value that does not fit the schema's type is an
  error instead of NULL. Nested columns are read only when their structure in the file matches the
  schema (refused otherwise), and a missing nested column is a NULL of its type. The 32-bit and
  64-bit offset forms of strings, binary and lists count as the same structure, so nested columns
  PyIceberg writes (it stores `large_string` and `large_list`) are read.
- **Reads of `main` used the last snapshot's schema.** A rename made after `main`'s last snapshot
  was not seen, and a pass-through PR then put the old name back. `main` is now read with the
  table's current schema (tags and snapshot ids with their own). Native writes to a branch other
  than `main` no longer change the table's current schema: they add their schema and record it as
  their snapshot's schema id. A LakeSail-path branch write, or a write that fails, sets the current
  schema back only if that write itself changed it, with a commit that asserts nobody changed it
  since; if someone did, their change is kept and a warning is logged. IceAge writes to one table
  are serialized within the IceAge process, including connector appends. Schema commits also
  assert the table's last assigned field id, so a concurrent schema change makes them fail instead
  of reusing field ids. A native write retried after a sequence-number collision (see B8 below)
  rewrites only its manifest and manifest list; it stops with a conflict, committing nothing, if
  the table's uuid, default partition spec or the schema it wrote with changed in the meantime
  (for a write to `main`: if the current schema is no longer that schema).
- **LakeSail-path PRs on tables with delete files failed and leaked their branch.** LakeSail 0.8
  refuses to overwrite a snapshot with delete files; IceAge now writes such snapshots natively.
  Any build that fails after creating its branch now drops that branch, so failed PRs no longer
  leave `pr_*` branches behind. Only snapshots the build wrote are dropped (or, when a LakeSail
  write failed after LakeSail created the branch, the snapshot it branched from), with a commit
  that asserts the branch still points at that snapshot; a failed native write drops nothing. The
  snapshot a LakeSail branch was created from is read back after `CREATE BRANCH`, so a commit to
  `main` in between does not make the drop miss. PR
  numbers are reserved before the build, so concurrent opens get different numbers. A PR never
  builds on a generated branch name that already exists on a target: a taken `pr_<n>` is skipped
  (the PR gets the next number), and a taken `try_<sha>` (a second A/B trial of the same bundle) or
  a branch still there after an update's drop is refused with `409`.
- **Rollbacks and reverts no longer overwrite a newer commit (B10).** The post-merge auto-rollback
  and `iceage revert` / `POST …/revert` now commit with `assert-ref-snapshot-id` on `main` (the
  merged snapshot, or `main` as it was when the revert was planned). If another writer moved `main`
  in between, the catalog refuses, nothing changes, the error says so (HTTP 409), and an audit event
  with outcome `REFUSED` is written (`table.auto_rollback` or `table.revert`). A refused
  auto-rollback still puts the table on hold and its alert says "rollback refused, main moved".
- **Snapshot writes never replace a commit they did not see (B8).** Every snapshot write asserts
  the ref it moves (`assert-ref-snapshot-id`) against the position it read before computing its
  rows; for a ref that does not exist yet it asserts `snapshot-id: null`. If another writer moved
  the ref, the write is refused with HTTP 409 and nothing is committed; the caller rebuilds from the
  new position (scheduled jobs on the next tick). The write is retried (at most 3 times, with
  jitter) only when the ref is still where it was read and the catalog rejected the snapshot's
  sequence number because another branch of the table committed first (HTTP 400
  `ValidationException` "Cannot add snapshot with sequence number …"). Conflicts are classified by
  HTTP status and error type, not by message text, and a 5xx (for example a commit whose state is
  unknown) is never retried. An earlier version of this entry said a lost race "re-applies the
  snapshot"; with `RefExpectation::Latest` that re-asserted the new head and could commit stale
  rows over a foreign commit. That is fixed.
- **A sync whose downstream rebuild fails records what it really did (B3).** Once the ingest has
  committed, the run is `SUCCEEDED` with its rows and snapshot and `last_run_at` moves, so a
  scheduled sync no longer re-ingests on every tick. Downstream rebuilds have their own result:
  `downstream_status` (`SUCCEEDED`, `FAILED`, `SKIPPED`) and `downstream_errors` on
  `GET /api/integrations/{id}/runs` and in the Integrations tab. One failing dependent no longer
  stops the others. `POST /api/integrations/{id}/run` now answers 200 with that record instead of
  an error when only the downstream part failed.
- **Temporary `integ_*` branches are always dropped (B2)**, whichever step of a downstream rebuild
  fails (build, gate, workflow, fast-forward or post-merge rule).
- **Failed scheduled jobs back off and alert once (B4).** A failing scheduled build, downstream
  rebuild or connector ingest waits 1, 2, 4 … minutes (at most 1 h) before the next attempt, raises
  one alert when a failure streak starts, and one recovery alert (resolving the first) on the next
  success. The streak is kept in SQLite, so it survives a restart. Forced runs ignore the backoff.
  The scheduler and a sync share a table's streak, so they no longer both rebuild a failing table
  every tick. Scheduled builds are now recorded in a new `scheduled_runs` table, readable at
  `GET /api/scheduler/runs?catalog_id=&table=` together with the table's open failure streak.
- **A scheduled result discarded because `main` moved is reported (B7).** The run is recorded as
  `SKIPPED_MAIN_MOVED`, one alert is raised ("Scheduled result discarded … main moved"), the tick
  logs it at `warn`, and the job stays eligible on the next tick (no backoff). The tick log now
  also shows failures and backoffs, not only successes.
- **The scheduler no longer races this server's own PR builds and merges on a table (B8).** Builds,
  merges and downstream rebuilds take an in-process lock per table; the scheduler skips a busy
  table until the next tick (`skipped_busy` in the tick report). Connector appends recompute from
  the new `main` when another writer commits first, instead of replacing that commit.
- **`auto_backport` on LTS channels (experimental, off by default).** The flag was stored and never
  read. It now defaults to `false` (API, CLI, SQLite and Postgres), `iceage channel create` takes
  `--auto-backport <true|false>`, and the backport runs only when the server is started with
  `ICEAGE_AUTO_BACKPORT=1`. Then, after a merge to `main` (PR merge, scheduled build or downstream
  rebuild), each LTS channel with `auto_backport: true` whose CURRENT channel publishes that table
  is backported (`channel_backports` row with trigger `auto:pr|scheduled|integration`). It skips a
  channel whose LTS or source table is on hold, backs off after a failure like a scheduled build
  (one alert per failure streak), and writes an audit event `channel.auto_backport` for every
  attempt (`SUCCESS`, `FAILED` or `SKIPPED`; actor `scheduler` or `pr-merge:#N`). A `dual_table`
  backport projects the rows to the LTS table's own columns and commits with an assertion on the
  LTS table's `main`; it is refused if that table has no columns. Without the switch, nothing runs
  automatically and manual `iceage channel backport` is unchanged. **Upgrading:** 0.1.x stored
  `auto_backport = 1` on every channel created through the CLI or API although it was never used,
  so the first start of this version clears it once on existing channels (logged at `warn` with the
  count). Set it again on the channels that should backport automatically. The reset runs in one
  `IMMEDIATE` transaction, so two processes opening the same database at once both start and the
  reset happens once.
- **A bundle can no longer read the table it writes.** Such a manifest rebuilt itself on every
  tick after a merge (each run moved its own input). Manifest validation, PR open and the
  scheduler now refuse it: "a bundle cannot read its own target".
- **`iceage revert <table>` without `--snapshot` restores the state before the last merged PR.**
  It used to go back one IceAge commit, which after a scheduled run is just the previous run. It
  now looks for the newest merged IceAge PR in `main`'s history and restores `main` as it was just
  before that merge (the PR's recorded base), undoing the PR and the runs on top of it; with no
  such PR it falls back to the previous IceAge-written snapshot. The CLI prints which snapshot it
  will restore and why before reverting, and the API returns it as `explanation`. Both say that the
  revert set `table-code.hold=true` and how to clear it. If the PR's base snapshot, or part of
  `main`'s history, has been expired, the error says so and asks for `--snapshot`.
- **A default revert no longer silently drops commits from other engines.** When `iceage revert`
  is run without `--snapshot` and the snapshots it would remove from `main` include ones IceAge did
  not write, it lists them and refuses. Pass `--snapshot <id>` or `--force` (API: `"force": true`)
  to go ahead. A snapshot counts as IceAge's if it has a `table-code.sha256` or `iceage.*` summary
  key, or if its Puffin statistics file contains IceAge's code blob (`rustlake-table-code-v1`);
  a statistics file from another engine (for example a Trino or Spark theta sketch) does not
  count, and neither does one that cannot be read. The "previous IceAge-written snapshot" fallback
  uses the same check on the code blob. When there is no earlier IceAge-written snapshot, the
  explanation says so and that the revert goes one commit back to the parent, and otherwise it
  says how many commits back the IceAge-written snapshot is.
- **New read-only preview: `GET /api/catalogs/{catalog}/tables/{fqn}/revert-plan[?snapshot_id=]`**
  (Approver). It returns the snapshot a revert would restore, why, the snapshots it would discard
  and which of those IceAge did not write. `iceage revert --dry-run` uses it with `--api-url`; a
  server without the route answers "too old for --dry-run" and nothing is changed. `POST …/revert`
  refuses a body with `"dry_run": true` (HTTP 400) instead of reverting. Not combinable with `--run`.
- **Reverts wait for, and hold off, other writers on the table.** `iceage revert` and
  `POST …/revert` take the same per-table lock as builds and merges. A `--run` revert that fails
  partway names the tables it already reverted ("revert stopped partway") and its audit outcome is
  `PARTIAL`; every refused or failed revert is now audited.
- **The scheduler re-checks a table after taking its lock.** A table put on hold, or whose `main`
  moved, between the scan and the lock is skipped (`skipped_changed`), so a revert made during a
  scan is not undone by a build computed before it.
- **Merges only fast-forward what was reviewed.** PR merges, scheduled runs and downstream rebuilds
  assert that the source branch is still at the snapshot that was checked, as well as `main`. Two
  concurrent merges of one PR: exactly one wins, the other answers "because it is merged" and the
  PR stays `MERGED` (it was left `OUT_OF_DATE`).
- **Partial fast-forward of a multi-table bundle is reported per table (B7).** The run is recorded
  as `PARTIAL_MAIN_MOVED` with the tables that merged, and the alert lists what merged and what was
  discarded. After 3 consecutive "main moved" results for a table the scheduler backs off.
- **Backoff survives a clock jump.** A retry time more than an hour in the future counts as expired.
- **`GET /api/scheduler/runs` redacts secrets** in run and streak errors. `scheduled_runs` keeps 30
  days and at most 10,000 rows, and is indexed by catalog and finish time.
- **A connector append that cannot re-read `main` now fails** instead of being treated as the end
  of history; only "table not found" ends the reload loop.
- **Self-loop check compares table names exactly.** `ns.t` and `NS.T` are different tables.
- **Postgres schema matches SQLite:** `scheduled_runs`, and `integration_runs.downstream_status` /
  `downstream_errors_json`.
- **Health no longer reports a false freshness breach for a table whose scheduled runs found
  nothing to change (B5).** Freshness now uses the later of `main`'s snapshot time and the last
  scheduled run that compared equal to that same `main`.
- **Pausing the scheduler survives a restart.** `POST /api/scheduler/pause` / `resume` store the
  flag in `kv_state` (`scheduler:paused`); on start-up a paused server logs that it is paused and
  how to resume. It is still per process while running: another instance sharing the database
  picks the flag up only when it starts.
- **CLI errors show their cause.** `error: loading bundle from …` now continues with the reason
  (for example a bundle that reads its own target); before, only the outer message was printed.
- **Stopping or killing the server no longer orphans transform processes or staged inputs (B13).**
  On Windows the server puts itself in a job object, so a hard kill (`Stop-Process`, a crash) also
  ends the Python/Node/Bash child it started. At start-up the server removes `iceage_exec_*` staging
  folders (which hold copies of input rows) older than twice the transform timeout (at least 10
  minutes). Container runs get a name and label (`iceage.exec=1`) and are removed with
  `docker rm -f` when they time out. On Linux and macOS a hard kill of a bare-metal server can
  still leave the child running until it ends or times out; in the container image stopping the
  container stops it.
- **Live integration tests run again.** `tests/Cargo.lock` was out of date (`--locked` refused to
  build) and `live_cicd` still expected the old `BLOCKED` status for a PR waiting for review
  (`AWAITING_REVIEW`). `ICEAGE_TEST_NAMESPACE_PREFIX` sets the prefix of the namespaces the live
  tests create and drop (default `iceage_test`).
- **Merge race when a Spark Connect engine is configured.** With `sail_remote` set, a merge checked
  that `main` had not moved and then called Sail's `fast_forward` procedure in a second step, so a
  commit landing in between could be overwritten. Merges now always go through one REST commit that
  carries `assert-ref-snapshot-id`, and the catalog refuses a stale merge.

### Docs

- `docs/EXECUTION.md`: which features need a Spark Connect engine (only SQL transforms,
  `sql_assert` gates and SQL preview), what runs without one, how close the scheduler is to an
  orchestrator, and a design sketch (not built) for Kubernetes, ECS and Lambda executors.
- LakeSail is described as optional on the site and in the README.

## 0.1.1 - 2026-12-21

### Security

- **Dev auth is refused on network-reachable addresses.** With `ICEAGE_AUTH_MODE=dev_header` (the
  default), any caller can act as any user, so `iceage serve` now refuses to start when the bind
  address is not loopback (for example `0.0.0.0`, which the Docker image uses) and says how to fix
  it. Set `ICEAGE_AUTH_MODE=enforced` and use API tokens, bind to `127.0.0.1`, or, for local
  evaluation only, set `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1`. With the opt-in the server logs a warning
  at startup and again at most every five minutes while requests arrive, and `/api/healthz` and
  `/api/auth/config` report `dev_auth_network_exposed: true`. Both compose files set the opt-in and
  publish ports on `127.0.0.1` only. **Upgrading:** a `docker run` of the image without one of these
  settings no longer starts.
- The README and `docs/ADOPTING.md` now state that catalog and route secrets are stored in plain
  text in SQLite, that the audit hash chain is unkeyed with no external anchor, and that the
  quickstart runs polyglot transforms in `dev_fallback` mode.

### Added

- **Iceberg REST config handshake and catalog prefix.** IceAge calls `GET /v1/config?warehouse=…`
  once per catalog, merges `defaults`, its own settings and `overrides`, and sends every request to
  `{uri}/v1/{prefix}/…`. Catalogs that answer `/v1/config` with 400, 404, 405 or 501 keep working
  without a prefix. Tested live on Cloudflare R2 with Basin Catalog: reads, PR, row diff, merge,
  revert and Puffin read-back with IceAge committing itself. Sail 0.8.0 branch writes to existing
  tables fail on Basin; see [docs/ADOPTING.md](docs/ADOPTING.md).
- **In-browser playground** at `/play/` on the landing site. `iceage-playground` is a
  Rust→WebAssembly model of IceAge's review rules (PRs, guardrails, approvals, signing, lineage and
  the audit chain, the same Rust code the server uses) over in-memory SQL tables (GlueSQL). It is
  not the storage stack: no Iceberg metadata, Parquet, object storage or LakeSail. State stays in
  the visitor's browser tab.
- **Recorded replay demo** at `/demo/` on the landing site. It is the real web UI built with
  `npm run build:demo` (Vite mode `demo`, base `/demo/`, output `site/demo/`), whose API client
  answers from `web/src/demo/recording.json` instead of a server. `scripts/record-demo.py` writes
  that file from a real run on a fresh `demo seed-multibranch`: every GET the UI makes in 12 states,
  and the real status and body of each action (merge refused 422, admin fast-forward refused 409,
  self-approval refused 403, approval, merge, LTS refresh, revert with a reason, and adopting a
  table written by PyIceberg). Requests that were not recorded say so and change nothing. Guided
  tours: `#/tour/ship-v2`, `blocked-hotfix`, `no-self-approval`, `revert`, `branches`, `adopt`.
  In demo builds all API calls go through one transport function (`web/src/demo/transport.ts`), so
  another in-browser engine can replace the recording. Normal builds are byte-for-byte unchanged.
- **Light theme for the demo.** Demo builds open in the light theme (`__ICEAGE_DEMO_THEME__`);
  a visitor's choice is kept in `localStorage`. Normal builds still open dark. Light-theme colours
  were raised to WCAG AA (4.5:1) and the commit graph, lineage graph and branch roles now use theme
  variables, so both themes are readable. The dark theme renders pixel-identical.
- **Tour videos.** `scripts/record-tour-videos.py` records each guided tour from the demo build
  with Playwright, in the light theme, to `site/assets/video/<id>.webm` (VP8, 1280x720, no audio)
  with a poster `<id>.jpg` and WebVTT captions `captions/<id>.vtt` taken from the tour text.
- **Landing screenshots** in `site/assets/screens/` were retaken from the demo build in the light
  theme at 2880x1800.

## v0.1.0 (first public release)

IceAge brings git-style commit history, branches, pull requests, CI checks, releases and rollbacks
to Apache Iceberg tables. Everything listed under "What is in it" was run against the quickstart
stack: MinIO, the Apache Iceberg REST fixture 1.10.1 (two catalogs) and LakeSail 0.8.0. Items under
"Known limitations" are real gaps in this release, not plans; plans are in
[docs/ROADMAP.md](docs/ROADMAP.md).

### What is in it

**Tables carry their code**

- Each snapshot can carry the Ed25519-signed bundle (SQL, WASM or a Python/Node/Bash program) that
  built it, stored as a `rustlake-table-code-v1` blob in a Puffin file. The blob is not listed in
  table metadata, so stock PyIceberg 0.12 still loads the table.
- Every build writes the input snapshot ids it read into the snapshot summary
  (`table-code.inputs`), so a snapshot can be rebuilt from exactly the same inputs.
- Keyring with `ACTIVE`, `HISTORICAL_VERIFY_ONLY` and `REVOKED` keys; signatures are checked before
  any bundle bytes are unpacked.

**Data pull requests**

- A PR builds the change on its own Iceberg branch and shows the code diff, the schema diff and a
  row diff (`EXCEPT ALL` on LakeSail, an Arrow diff without it).
- Fair row diffs: when the PR's inputs differ from the ones `main` was built from, IceAge re-runs
  `main`'s code on the PR's input snapshots into a temporary control branch and diffs against that,
  so the row diff shows the code change and not input drift. The PR records how its baseline was
  made (`main_snapshot`, `control_rebuild` or `new_table`).
- Schema diffs compare the schema each snapshot was written with. Building a wider schema on a
  branch no longer changes the schema of `main`'s later snapshots.
- Statuses: *Awaiting review*, *Checks failing*, *Out of date*, *Ready*, *Merged*, *Closed*.
- *Out of date*: when `main` moves after a PR was built, merge is refused with both snapshot ids.
  *Update branch* (UI, `POST /api/prs/{id}/update-branch`, `iceage pr update-branch`) rebuilds the
  branch on the new `main`, keeps approvals and re-runs every check. *Recheck* does the same.
- The PR page shows a sample of the rows the branch adds and removes.
- Approvals record who approved and when. With `require_independent_approver`, the author cannot
  approve their own PR.
- Removing or loosening a quality gate, an `after` rule or a schema contract is a guardrail
  violation until someone other than the author approves. The PR lists what was weakened.
- Merged and closed PRs do not expire and cannot be rechecked.
- `iceage pr ab` opens one PR per candidate so reviewers can compare them side by side.

**Merge, revert, hold**

- Merging fast-forwards `main` and makes the merged snapshot's schema the table's current schema in
  the same commit. Revert does the same for the snapshot it restores, and restores data and code
  together. The UI asks for confirmation and a reason; the reason is written to the audit log.
- `table-code.hold` stops scheduled runs from overwriting a table.
- Tags are immutable: re-tagging the same snapshot is a no-op, moving an existing tag is refused.

**Scheduling**

- Cron and input-change triggers per table. A scheduled run whose output matches `main` (same
  columns, zero-row diff) commits nothing and drops its branch, so open PRs stay mergeable.
- The scheduler holds a lease that a heartbeat renews every 15 seconds; the UI shows which process
  is the leader.

**LTS release channels**

- Channels bind a tier (`CURRENT`, `LTS`, `CANARY`, `RETIRED`) to a ref or a compatibility view.
- `compat_view` LTS channels: "Refresh LTS view" rebuilds a view over the latest data limited to
  the LTS columns. `iceberg_branch` LTS channels: a backport writes a new snapshot on the LTS ref with
  the source rows projected to the LTS columns; the ref never moves onto a v2 snapshot.
- Readers are registered by hand, by heartbeat, or by queries that name themselves with
  `X-IceAge-Consumer`. Ad-hoc SQL preview queries are not recorded as readers.
- `retire` refuses while a registered reader is still on the channel.

**Existing tables**

- Tables created by other tools are listed with their existing snapshot history (shown as
  unmanaged writes); a PR can attach code to them and later IceAge commits carry it. PyIceberg and
  Spark Connect readers keep working. See [docs/ADOPTING.md](docs/ADOPTING.md).

**Operations**

- Web UI and REST API on port 18095, CLI with `--api-url`.
- Roles (viewer, engineer, approver, admin), API tokens, `ICEAGE_AUTH_MODE=enforced`.
- Audit log in a SHA-256 hash chain, verifiable with `GET /api/audit-events/verify`. PR creation,
  updates, approvals, merges, closes and reverts are recorded under the real caller.
- `iceage demo seed-multibranch` resets the demo to the same state every time it runs.
- GitOps export/import of the control plane with secrets replaced by placeholders.
- One-command quickstart: `docker compose -f docker-compose.quickstart.yml up -d --build`.

### Known limitations

- **Single replica only.** All state, including the scheduler lease, lives in one SQLite file.
  `ICEAGE_DATABASE_URL` is parsed and probed but nothing is stored in Postgres.
- **No SSO and no TLS.** Authentication is API tokens, or identity headers in the default dev mode.
  Put a TLS-terminating proxy in front.
- **Only MinIO, the Iceberg REST fixture and LakeSail 0.8.0 have been run.** AWS (S3, S3 Tables,
  Glue), Azure and GCP routes are configuration that has not been tested against real accounts.
- **Multi-table merges and rollbacks are not atomic.** Each table is its own Iceberg commit.
- **A/B experiments and canary releases are not built.** `CANARY` is a label; IceAge does not split
  traffic. `iceage pr ab` only opens parallel PRs.
- **Readers are not discovered automatically**, and sunset policies do not stop a query engine from
  reading a table; they only control registrations and heartbeats.
- **Reading an `iceberg_branch` LTS ref by name** (`VERSION AS OF 'lts_v1'`) uses the table's
  current schema, so v2 columns appear as NULL. Reading the LTS snapshot by id, or using a
  `compat_view` channel, returns exactly the LTS columns.
- **A PR that adds a column** counts every row where the new column is non-null as changed in the
  row diff.
- **Scheduled runs that commit nothing still leave an unreferenced snapshot** in table metadata until
  snapshots are expired.
- **Sail 0.8.0** recognises `rewrite_table_path` but does not implement it.
- **Adoption does not reconstruct old code.** Snapshots written before a table was adopted have no
  code, and writers that go around IceAge are recorded as unmanaged, not blocked.
- **No upgrade path** between IceAge versions is documented yet, and there is no `/metrics` endpoint.
- The walkthrough video was recorded before this release's wording and status changes.
