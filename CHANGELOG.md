# Changelog

## Unreleased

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
  are serialized within the IceAge process. Schema commits also assert the table's last assigned
  field id, so a concurrent schema change makes them fail instead of reusing field ids.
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
- **Live integration tests run again.** `tests/Cargo.lock` was out of date (`--locked` refused to
  build) and `live_cicd` still expected the old `BLOCKED` status for a PR waiting for review
  (`AWAITING_REVIEW`). `ICEAGE_TEST_NAMESPACE_PREFIX` sets the prefix of the namespaces the live
  tests create and drop (default `iceage_test`).
- **Merge race when a Spark Connect engine is configured.** With `sail_remote` set, a merge checked
  that `main` had not moved and then called Sail's `fast_forward` procedure in a second step, so a
  commit landing in between could be overwritten. Merges now always go through one REST commit that
  carries `assert-ref-snapshot-id`, and the catalog refuses a stale merge.

### Security

- **The server no longer runs `exec` scripts as its own subprocess unless asked.** `iceage serve`
  used to enable the host-subprocess fallback by itself whenever Docker was unavailable, so a
  Python, Node or Bash transform ran as the IceAge process, with access to its state database and
  signing keys. The fallback now needs `ICEAGE_POLYGLOT_SANDBOX=dev_fallback`; without it such runs
  fail with `SandboxUnavailable`. **Upgrading:** the Docker Compose files already set it. If you
  run `iceage serve` or local CLI builds without Docker, set it for local evaluation only, or make
  Docker available.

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
