# What IceAge runs on its own: schedules, triggers and background jobs

This page lists everything IceAge does without a person clicking, says whether each one works,
and records what happened when we ran them. It answers the question "is the scheduler just
materialized views?" (short answer: no, and IceAge has no real materialized views; see section 1).

- Section 2 is read from the code at commit `66e6e2c` (v0.1.1+), with file and line references.
- Section 3 is **measured**: a live run on 2026-12-21, 19:36–20:00 UTC.
- Sections 4 and 5 are bugs and gaps found by reading and running. Section 4 now has a **Status**
  column for branch `fix/scheduler-safety`, which fixes B1–B5, B7, B8, B10 and B13 and part of B9,
  and makes a scheduler pause survive restarts (inventory item 21).
- Section 3.14 is **measured**: the same kind of live run repeated on that branch on 2026-12-21,
  21:14–21:30 UTC. Section 3.15 is **measured**: a short re-check after a review of that branch.
  Sections 1 to 3.13 still describe `66e6e2c`, before the fixes.
- Sections 6 and 7 are **ideas only**: nothing there is built.

## 1. Short answer

There is one background loop (`crates/iceage-server/src/background.rs:63-233`). Every
`--bg-interval` seconds (default 60, `crates/iceage-cli/src/cli.rs:720-722`) the instance that
holds the lease does four things, one after the other, in the server process:

1. **Scheduled and input-triggered builds** of every table that carries signed code
   (`crates/iceage-cicd/src/scheduler.rs:65-449`).
2. **Asset health scoring** of every table, view and integration, with alerts
   (`crates/iceage-ops/src/health.rs:94-145`).
3. **Integrations (connector syncs)** whose own cron is due, each followed by rebuilds of the
   tables downstream of it (`background.rs:184-222`, `crates/iceage-ops/src/integrations.rs:333-683`).
4. **Migration sunset checks**, which raise alerts (`background.rs:224-230`,
   `crates/iceage-cicd/src/migrations.rs:284-380`).

Plus a lease heartbeat every 15 s (`background.rs:32-61`) and webhook delivery for every alert
(`crates/iceage-cicd/src/alerts.rs:153-166`, `314-400`).

**"MVs" in IceAge are tables with code attached.** The lineage graph labels any table whose current
snapshot carries a signed bundle as `MaterializedView` (`crates/iceage-core/src/lineage.rs:114-122`);
the API calls it `asset_kind: "mv"` (`crates/iceage-server/src/routes.rs:732`). They are ordinary
Iceberg tables rebuilt by IceAge. IceAge does not create, read or refresh Iceberg, Trino or Starburst
materialized views, and it ignores view properties (section 6).

**Things people may expect to be scheduled but are not:** auto-backports to LTS channels (the flag
is stored and never read at `66e6e2c`; on `fix/scheduler-safety` it runs only when the server is
started with `ICEAGE_AUTO_BACKPORT=1`, as an experimental feature, see B1), table maintenance (no snapshot expiry, compaction or orphan cleanup),
branch expiry (old branches raise an alert but are never dropped), consumer staleness, git polling,
plugin hooks on a timer, cron in workflow YAML, and retention of IceAge's own tables.

## 2. Inventory

Verdict key: **works** (ran it, did what it says), **partly** (runs, with the problems listed),
**no** (not implemented, or the setting does nothing).

| # | Activity | Trigger | Runs where | Writes | On failure | Overlap / locking | Shows in UI/API | Test | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| 1 | Background loop + leader lease | interval `--bg-interval`; lease TTL 45 s, heartbeat 15 s (`state.rs:31-32`, `background.rs:32-61`) | in process (tokio) | `scheduler_leases` row in `state.db` (`db.rs:2493-2589`) | tick errors are logged at `debug` and dropped (`background.rs:163-166`) | one tick at a time per process; missed ticks are skipped (`MissedTickBehavior::Skip`, `background.rs:68`). Lease is in SQLite, so only one instance is safe | `GET /api/scheduler/status` (leader, lease, `last_tick_at`, paused) | lease unit test `db.rs:3073-3160`; no test of `run_background_tick` itself | **partly** |
| 2 | Cron build of a table (`manifest.schedule`) | 5-field cron, macros, `@every`, `rate()`, `cron()`; UTC only (`cron.rs:248-406`, `509-520`) | in process: Wasmtime, host subprocess or `docker run` (`runner.rs:211-278`) | snapshot on `sched_<id>` branch → gates → fast-forward `main` with `assert-ref-snapshot-id` → post-merge `after` rules, auto-rollback + hold (`scheduler.rs:214-446`) | branch dropped, `Warning` alert, **re-runs every tick** while due (`scheduler.rs:275-297`); no retry count, no backoff | no per-table lock; `main` is protected by the fast-forward assertion; a PR build at the same moment can make the branch write fail (section 3.6) | log line on success only; alerts; no run table | `scheduler.rs:472-736` (input advance, hold, identical output) | **partly** |
| 3 | Input-change trigger | an input table's current snapshot differs from the pins stored with the code (`scheduler.rs:153-179`) | same as 2 | same as 2 | same as 2 | same as 2 | same as 2 | `scheduler.rs:473` | **works**, same failure handling as 2 |
| 4 | Skip-if-unchanged | output equals `main` (schema + row multiset) | in process | drops branch; `kv_state` marker `sched:<cat>:<fqn>` (`scheduler.rs:342-391`) | — | — | log line `unchanged=[…]` | `scheduler.rs:609` | **partly**: commits nothing, but the throwaway snapshot stays in table metadata, and health then reports a false freshness breach (bugs B5, B6) |
| 5 | Connector sync (object store, Postgres, MySQL, HTTP) | integration's own cron, judged against `last_run_at` (`background.rs:184-222`) | in process | writes **straight to `main`** of the target, no branch, no gates, no hold check (`integrations.rs:406-449`, `452-502`) | run row `FAILED`, `Critical` alert, `last_run_at` not updated, so it **re-runs every tick** (`integrations.rs:380-401`) | none; main write has no requirement (`iceberg.rs:1598`) | `GET /api/integrations/{id}/runs`; Integrations tab | `integrations.rs:2126`, `2286` | **partly** |
| 6 | Downstream rebuild after a sync ("DAG trigger") | sync ingested >0 rows and `trigger_downstream` | in process | `integ_<id>` branch → gates → fast-forward → post-merge rules (`integrations.rs:504-683`) | any error aborts the whole sync with `?`; **the `integ_*` branch is never dropped** (bug B2) | BFS order, not topological (`lineage.rs:356-380`) | listed in the run's `downstream_triggered` | `integrations.rs:2286` | **partly** |
| 7 | Asset health scoring | every tick, every table, view and integration | in process; reads up to 10 000 rows per gated table (`health.rs:410-415`) | one `asset_health_snapshots` row per asset per tick, never pruned (`health.rs:106`, `db.rs:2017-2031`); alerts | alerts deduplicated against OPEN alerts (`alerts.rs:179-196`) | — | Asset Health tab, `/api/asset-health` | `health.rs:1278`, `1506` | **partly** |
| 8 | Branch age | part of 7: any non-`main` ref older than `max_branch_age_hours` (`health.rs:449-489`) | in process | alert + score only | — | — | health issues | `health.rs:1278` | **alert only**; nothing is ever dropped |
| 9 | Table maintenance (expire snapshots, compaction, orphan files) | — | — | — | health says "snapshot expiration/compaction recommended" when >25 snapshots (`health.rs:493-505`) | — | health issue | — | **no** |
| 10 | Auto-backport to LTS channels | none. `auto_backport` is stored (`channels.rs:73`, `377`; `db.rs:781`) and never read | — | — | — | — | UI shows "auto-backport on" (`web/src/pages/ReleaseChannelsTab.tsx:436-437`) | backport tests call it by hand (`channels.rs:1302`, `1400`) | **no** (manual backport works). On `fix/scheduler-safety`: experimental, runs only with `ICEAGE_AUTO_BACKPORT=1`, flag defaults to `false` (B1) |
| 11 | LTS compatibility view refresh | only inside a manual backport (`channels.rs:745-764`) | in process; REST `create_view` | Iceberg view | backport row `FAILED` | — | channel detail, backports list | `channels.rs:1213` | **manual only** |
| 12 | Migration sunset alerts | every tick (`background.rs:224-230`) | in process | alerts | — | — | alerts | `migrations.rs:545-581` | **works**; the warning title contains the days left, so it re-alerts daily by design (`migrations.rs:345-348`) |
| 13 | Release-channel sunset | computed when a channel is read (`channels.rs:246-270`) | — | — | `sunset_policy` is not enforced | — | channel detail | — | **no** background job |
| 14 | Consumer heartbeats / staleness | push: `POST /api/channels/{id}/consumers/heartbeat`, and passive reads seen by `/sql` (`channels.rs:471-620`) | in process, on request | `last_seen_at`, read counts | — | — | channel consumers | `channels.rs:1213-1300` | **recording works; no staleness job** |
| 15 | Alerts → webhooks | every alert | in process; scheduler and integration alerts are sent on a spawned task (`alerts.rs:153-166`); health and sunset alerts are awaited inside the tick (`health.rs:559-561`) | `webhook_deliveries` rows | 3 attempts, waits 200 ms then 1 s (`alerts.rs:16-17`, `380-392`), then gives up; no redelivery queue | — | Settings → webhooks, delivery log | `alerts.rs:482` | **partly** |
| 16 | Workflow YAML `on: schedule` | not a timer. A workflow with `schedule` runs after every scheduled build, for every table (`scheduler.rs:300-329`); any cron under `on.schedule` is ignored (`workflows.rs:75-98`) | in process | `workflow_runs` | **result ignored**: a failing schedule workflow does not stop the merge (`scheduler.rs:326-329`) | — | `/api/workflow-runs` | `workflows.rs:884` | **partly** (audit only) |
| 17 | Manifest `triggers` block (`on_input_change`, `on_cron`, `workflows`) | parsed (`bundle.rs:98-105`, `148`), never read | — | — | — | — | — | — | **no**: `on_input_change: false` does not stop input triggers |
| 18 | Git repository sync | on request only: opening a PR or `run --from-git` (`git_repo.rs:190-215`) | `git` host binary | local checkout | — | — | — | `git_repo.rs:741+` | **no** schedule, no push webhook |
| 19 | Plugin hooks on a timer | none; plugins run as PR/merge hooks and gates only (`plugins.rs`) | — | — | — | — | — | — | **no** |
| 20 | Audit / retention jobs | none. `audit_events`, `alerts`, `asset_health_snapshots`, `webhook_deliveries`, `integration_runs`, `kv_state` all grow without limit | — | — | — | — | `iceage audit verify` checks the hash chain | — | **no** |
| 21 | Pause / resume | `POST /api/scheduler/pause` / `resume`, Admin only (`routes.rs:4539-4577`) | in-memory flag (`state.rs:113`, `135-141`) | audit event | pause does not stop a tick already running; **not persisted**; the paused node stops renewing the lease, so another node would take over | — | status `paused` | pause endpoint tests (`crates/iceage-server/src/lib.rs:859`, `917`) | **partly**. On `fix/scheduler-safety` the flag is stored in `kv_state` and survives a restart (measured, 3.14) |

### 2.1 Scoping an instance, re-runs after a fix, and schema changes (experiment branch)

- `ICEAGE_SCHEDULER_NAMESPACES` (comma-separated, for example `mart,app`; unset or empty = all
  namespaces). The scheduler and the health loop of this instance only look at these namespaces,
  so two instances sharing one catalog do not rebuild each other's tables or raise health and
  unsigned-write alerts for them. The scope is logged once at startup.
- Merging a PR whose target has an open build-failure streak marks it; the next tick builds it at
  once (no backoff) with reason `forced_after_fix_merge`. A success resolves the failure alert.
- A scheduled build whose columns or types differ from `main` is not fast-forwarded unless the
  target's guardrail `schema_change_policy` is `allow`. The run is recorded as
  `SCHEMA_CHANGE_BLOCKED`, the table is put on hold, and one drift alert (warning) lists the
  added, removed and retyped columns and says a reviewed PR is needed.
- The gate sets two table properties: `table-code.hold=true` and `iceage.hold_reason=schema_change`.
  When a PR merges into a table carrying that reason, `merge_pr` removes both properties and
  resolves the gate's drift alert (the log says the reviewed PR #N published the schema); the next
  scheduled build compares against the new `main`. Holds without that reason (post-merge check,
  revert, manual) are never released by a merge. The manual release
  (`POST /tables/{fqn}/hold {hold:false}`) removes the reason property too.

## 3. Live run (measured)

### 3.1 Setup

- Build: `cargo build -p iceage-cli` at `66e6e2c` with `CARGO_TARGET_DIR` on its own drive
  folder, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0` (5 min 13 s cold).
- Infra: the quickstart MinIO. **A separate Iceberg REST catalog** (`apache/iceberg-rest-fixture:1.10.1`
  on `127.0.0.1:18189`, warehouse `s3://warehouse/sched_iso/`) instead of the shared one on
  `:18181`. Reason: the scheduler scans every namespace of every catalog and has no namespace
  filter, so pointing a second IceAge at the shared catalog could rebuild other people's tables
  (for example an input-triggered rebuild of `mart.*`). All tables were in namespace `sched_demo`.
- `ICEAGE_CATALOG_B_URI=http://127.0.0.1:1` (unreachable on purpose), `ICEAGE_SAIL_REMOTE=` (empty,
  so no Spark Connect: the native path), `ICEAGE_POLYGLOT_SANDBOX=dev` (Python runs as a host
  subprocess), `iceage serve --bind 127.0.0.1:18140 --bg-interval 15`.
- `iceage demo seed-multibranch` was **not** used: it always writes `mart.orders_revenue` and has no
  namespace option (`crates/iceage-server/src/demo.rs:27-28`).
- Bundles (all `exec`/Python/JSONL), opened with `iceage pr open --bundle …`, approved by a second
  name and merged with `iceage pr merge`:

| Table | Code | Schedule / inputs | Checks |
|---|---|---|---|
| `sched_demo.cron_mv` | 3 rows stamped with the current minute | `* * * * *` | `min_rows 3`, `unique id` |
| `sched_demo.orders_total` | sum of `raw_orders.amount` | input `raw_orders` | `min_rows 1`; after-rule `max_change total 50%` |
| `sched_demo.flaky` | null in `v` when `flag` table holds 1 | `* * * * *` + input `flag` | `not_null v` |
| `sched_demo.slow` | sleeps 25 s | `* * * * *` | `min_rows 1` |
| `sched_demo.steady` | 2 constant rows | `* * * * *` | none |

- Integrations: `sched_orders_feed` (object store CSV → `sched_demo.raw_orders`, overwrite,
  `trigger_downstream`) and `sched_flag_feed` (CSV → `sched_demo.flag`).
- A local webhook receiver that always answers HTTP 500, subscribed to `*`.

### 3.2 Cron build, gates, merge

```
19:37:23 PRs #1-#3 merged; cron_mv main at 19:37:17
19:38:06 scheduler tick catalog=site-a committed=["sched_demo.cron_mv (schedule_due(* * * * *))",
         "sched_demo.flaky (schedule_due(* * * * *))"]          -> cron_mv main 4218930313324220680
```

Fires once per minute, on the first tick after the minute (lag up to `--bg-interval`). Two Python
builds with gates and fast-forward took ~1.4 s of tick time. The `sched_*` branch is dropped after
each run. **Works.**

### 3.3 Input-change trigger

`sched_flag_feed` re-synced at 19:38:43 (new `flag` snapshot 2646660019163274188); the next tick at
19:38:50 rebuilt `flaky` and found the output identical (`unchanged=["sched_demo.flaky"]`). After the
flag went back to 0 at 19:43:12: `committed=["sched_demo.flaky (inputs_changed)"]` at 19:43:20.
**Works.** The "unchanged" run still left its snapshot in `flaky`'s metadata (3 snapshots after
it, one of them on no branch and not an ancestor of `main`).

### 3.4 Connector sync → downstream rebuild, and post-merge rollback

```
19:39:08 orders_2.csv uploaded; POST /api/integrations/sched_orders_feed/run   (0.49 s)
         {"status":"SUCCEEDED","rows_ingested":3,"downstream_triggered":["sched_demo.orders_total"]}
19:39:15 orders_3.csv (amount 100) uploaded; run again
         {"error":"Lifecycle hook 'post-merge-after-rules' failed: sched_demo.orders_total.total
          moved 285.7%, exceeding max_change limit 50%","code":"HOOK_FAILED"}
```

After the second run: `orders_total` was rolled back to 3567542223225220195 and set
`table-code.hold=true` (the circuit breaker works), **but** `raw_orders` had already moved to
3529915086914432238 (4 rows) while the run history says:

```
19:39:15 FAILED rows_ingested=0 snapshot_id=None
```

and `last_run_at` stayed at 19:39:09. The ingest happened; the record says it did not (bug B3).

### 3.5 A failing gate on the next ticks

At 19:39:36 the flag file was set to 1 and `sched_flag_feed` was given `schedule: "* * * * *"` and
`trigger_downstream: true`. Over the next ~3.5 minutes (to 19:43:00):

| What | Count |
|---|---|
| `sched_flag_feed` runs (schedule is once a minute) | 14, all `FAILED`, one per tick (15-27 s apart) |
| `flag` snapshots written by those runs | about 10 (each "failed" run still overwrote `flag`; 12 snapshots in total at 19:42:19) |
| alerts "Integration 'sched_flag_feed' failed" (Critical) | 12, not deduplicated |
| alerts "Scheduled refresh failed on sched_demo.flaky" | 11, not deduplicated |
| `integ_*` branches left on `flaky` | 10 by 19:42, 13 at the end |
| `flaky` snapshots in metadata | 23 by 19:42, 46 at 20:00 (main moved ~20 times) |
| webhook POSTs to the failing receiver | 92 for 31 alerts: 3 attempts each, gaps 0.21 s and 1.02 s, then dropped |

Both the scheduler (input changed) and the integration (downstream) rebuilt `flaky` on every tick,
so each tick ran two failing builds. Tick spacing stretched from 15 s to 24-27 s.

### 3.6 Two writers on one table, and merge vs scheduled run

- **PR build vs scheduled build.** PR #5 (`slow` v1.0.1) was being built while the scheduled `slow`
  run was computing. Both took ~25 s and committed at the same moment. The scheduled run failed:
  `Iceberg REST HTTP 400 … Cannot add snapshot with sequence number 2 older than last sequence number 2`
  (alert at 19:47:31). The catalog refused the second commit, so nothing was corrupted, but there
  was no retry: the run just failed and re-fired next tick.
- **A PR on a table rebuilt every minute is hard to merge.** Twice, `pr merge 5` returned
  `Conflict: main on sched_demo.slow has moved since PR #5 was built`, and `pr update-branch` (25 s)
  was overtaken by the next scheduled commit. The protection is right; the user experience is that
  the PR can only land if the scheduler is paused.
- **Merge during a scheduled compute.** With the scheduler paused, PR #5 was rebuilt; on resume
  (19:52:17) the scheduled `slow` run started, and `pr merge 5` at 19:52:24 succeeded. The scheduled
  run then wrote snapshot 1718843347514443018 (old code, v1.0.0) and its fast-forward was
  **refused** because `main` no longer matched the base it captured: `main` stayed on PR #5's
  604954155455039693. Correct outcome. But nothing reported it: the tick log listed only the other
  two tables, and no alert was raised (bug B7).

### 3.7 Overlap and head-of-line blocking

Ticks never overlap within one process. A 25 s job made one tick take ~40 s (gap 19:57:49 →
19:58:53 between tick lines), during which no other table, health check or integration ran; missed
ticks are skipped, not queued.

### 3.8 Pause, resume and catch-up

```
19:43:28 POST /api/scheduler/pause -> {"ok":true,"paused":true}
19:45:10 status: paused=true scheduler_leader=false lease_expires_at=19:44:05 (heartbeat stopped)
19:45:28 POST /api/scheduler/resume
19:45:47 committed cron_mv, flaky (one run each)
```

The 19:44 and 19:45 fires collapsed into one run: **no catch-up**. Pause did not stop the tick that
was already running at 19:51:17 (it committed `slow` at 19:51:31).

### 3.9 Restart

- **Kill during a run (19:53:28).** The Python child kept running after the server died, and its
  temp folder (`%TEMP%\iceage_exec_*`, holding the staged input rows) was left behind. The same
  happened on the second kill at 20:00. Killing during compute leaves no `sched_*` branch (the
  branch is created at write time); killing between the branch write and the fast-forward would.
- **New instance takes the lease after the TTL.** Restarted at 19:53:37 as a new instance id: not
  leader at 19:53:44, 19:53:56, 19:54:08; leader with fencing token 2 at 19:54:19. About 31 s
  with no scheduling (worst case TTL 45 s + heartbeat 15 s). With the default random instance id
  (`state.rs:121-124`) every restart pays this.
- **Pause is lost on restart.** Paused, killed, restarted: `paused=false`, leader, scheduling again.

### 3.10 Auto-backport

CURRENT (`main`) and LTS (`lts_v1`, `auto_backport: true`) channels were created on `cron_mv` at
19:39:46. By 19:42:58, after three scheduled merges: `backports 0`, `lts_v1` still on
3277927595700613001. A manual `POST /api/channels/{id}/backport` took 1.3 s and moved `lts_v1` to
3194419386817328539. **Auto-backport does not exist; manual works.**

### 3.11 Health

- `asset_health_snapshots`: 436 rows in 23 minutes (one per asset per tick).
- **False freshness breach.** `steady` ran on schedule and produced identical output
  (`unchanged=["sched_demo.steady"]` at 19:58:45), yet health scored it
  `freshness 45, "Freshness SLA breach … overdue by 151s"` and raised an alert (bug B5).
- `state.db` at the end: 37 alerts, 111 webhook delivery rows, 19 integration runs, 1 backport.

### 3.12 Clean-up

Server stopped, webhook receiver stopped, the separate REST catalog container removed, orphan
Python process and temp folders removed, `cargo clean` on the build folder (2.9 GiB). Test files
remain in MinIO under `jobs/sched_demo/` and `warehouse/sched_iso/`.

### 3.13 Not exercised

Postgres, MySQL and HTTP connectors (only object store); `sql` bundles and Spark Connect;
`docker` sandbox mode; webhooks that succeed; two IceAge instances sharing one `state.db`;
migration sunsets; Kubernetes.

### 3.14 Re-run on `fix/scheduler-safety` (measured)

Same machine, a separate `apache/iceberg-rest-fixture` container used only for this run, the
existing MinIO, IceAge on `127.0.0.1:18160` with `--bg-interval 15`, namespace `schedfix_demo`,
Python in dev mode. Tables: `flag` (HTTP integration, every minute, triggers downstream), `flaky`
(reads `flag`; its `not_null(v)` gate fails while `flag = 1`), `slow` (sleeps 20 s, every
minute), and an integration `deadsrc` whose URL refuses connections. Times are UTC.

- **Sync whose downstream rebuild fails (B3, B2).** With `flag = 1`, the 21:16:39 sync is recorded
  `SUCCEEDED` with its snapshot, `downstream_status: FAILED` and the error
  `schedfix_demo.flaky: Quality gate failed: ["not_null(v)"]`. `last_run_at` moved on every run
  (21:17:03, 21:18:03, …), so the sync ran once a minute, not every tick. Next syncs record
  `downstream_status: SKIPPED` while `flaky` waits out its backoff. `flaky` had no `integ_*` ref
  afterwards.
- **Backoff and one alert per streak (B4).** `flaky` failed at 21:16:43, 21:17:51 and 21:19:58
  (gaps of 1 then 2 minutes; the next attempt was set for 21:23:58, 4 minutes on). One alert,
  "Scheduled refresh failed on schedfix_demo.flaky", for all three. After `flag` went back to 0 the
  21:24:01 rebuild succeeded, raised one "Scheduled refresh recovered … following 3 failed
  attempt(s)" alert and resolved the failure alert. `GET /api/scheduler/runs` showed the streak
  (`failures`, `next_attempt_at`, `last_error`) while it lasted and `null` after. The dead
  integration ran at 21:20:03, 21:21:39 and 21:23:44 instead of every minute, with one
  "Integration 'deadsrc' failed" alert (health scoring raised its own separate "health critical"
  alert, as before).
- **Fast-forward refused because `main` moved (B7).** A script moved `main` of `slow` at 21:18:34
  while its 20 s transform ran. At 21:18:35 the run was recorded `SKIPPED_MAIN_MOVED`, logged at
  `warn` (`main_moved=["schedfix_demo.slow"]`) and alerted once; the next tick (21:19:04) built
  and committed on top of the new `main`, and the alert was resolved.
- **Revert when `main` moved (B10).** A `pre-rollback` hook moved `main` of `flaky` during
  `iceage revert`. Both the local CLI and `POST …/revert` refused with
  `rollback refused: main on schedfix_demo.flaky moved since the rollback was planned (expected
  snapshot …, main is now …); nothing was changed`; the API returned 409 and wrote audit event
  `table.revert` / `REFUSED` / 409. `main` stayed where the other writer put it. (The local CLI
  writes no audit events at all, refused or not; that is unchanged.)
- **Revert default target.** After PR #3 was merged on `flaky` and two runs landed on top,
  `iceage revert schedfix_demo.flaky --dry-run` (local CLI) printed "snapshot 3563856854587034121 is main as it
  was just before PR #3 ("flaky v1.1.0") was merged at 21:21:20…; restoring it undoes the PR and
  the 2 commit(s) made on top of it since", which matched the snapshot chain. The real revert
  (through the API) printed the same reason and the hold note; `POST …/hold {"hold": false}`
  cleared the hold. With only the PR that created the table left, the default was refused: "PR #1
  created schedfix_demo.flaky, so there is no pre-merge snapshot to restore; pass --snapshot".
- **Bundle that reads its own target.** `iceage pr open` with `inputs.me = schedfix_demo.flaky`
  on a bundle writing `schedfix_demo.flaky` was refused: "input "me" reads schedfix_demo.flaky,
  which this bundle writes: a bundle cannot read its own target …".
- **Hard kill (B13, Windows).** `Stop-Process -Force` on the server while `slow`'s transform ran:
  the Python child (its own pid) was gone 2 s later. The staging folder stayed; start-up removes
  such folders only once they are older than twice the transform timeout (at least 10 minutes),
  so the immediate restart logged `stale_exec_dirs_removed=0`; the restart at 21:40:41, 12.5
  minutes after the kill, logged `stale_exec_dirs_removed=1` and the folder was gone.

- **Freshness of an unchanged table (B5).** `steady` (same two rows every run, every minute) was
  merged at 21:40:36; the scheduler found it unchanged at 21:41:33, 21:42:36 and 21:43:28. At
  21:43:59 its health was `freshness_score 100` with no issue and no alert (at `66e6e2c` the same
  setup breached after 151 s, section 3.11). Each unchanged run still leaves a snapshot (4 by
  then; B6 is not fixed).
- **Pause across a restart.** `POST /api/scheduler/pause`, then the server was killed and started
  again: it logged "scheduler is paused (set before this restart)" and `GET /api/scheduler/status`
  returned `paused: true` until `POST /api/scheduler/resume`.

Not re-run live: B1 auto-backport and B8 retries (unit tests only), and Linux/macOS hard kill.

### 3.15 Re-check after review (measured)

Same machine, a fresh `apache/iceberg-rest-fixture` container used only for this check, the
existing MinIO, namespace `schedfix_rc`, IceAge (this branch, after merging `release/v0.1.2`) on
`127.0.0.1:18160` with `--bg-interval 15`. Between IceAge and the catalog sat a small HTTP proxy
that, when armed for a table, first made a commit of its own on that table (moving `main` to an
older snapshot, as another engine could) and then forwarded IceAge's commit. Times are UTC,
2026-12-21.

- **A foreign commit is no longer overwritten (H3).** The HTTP integration `feed`
  (`overwrite`) synced twice; then the proxy was armed and `feed` was synced with 3 rows. At
  22:51:31 the proxy moved `main` from 4044030247928458646 to 941408577963815368; IceAge's
  commit carried `assert-ref-snapshot-id main = 4044030247928458646`, the catalog answered 409,
  and IceAge did not retry. `POST /api/integrations/feed/run` answered 409 "main on
  schedfix_rc.feed moved while writing (expected 4044030247928458646, now 941408577963815368);
  nothing was committed". `main` stayed at 941408577963815368 with 2 rows.
- **A revert waits for a running build and is not undone (M1).** A `POST …/revert` of
  `schedfix_rc.slow` (25 s transform, every minute) was sent 5 s after the transform started
  (22:56:59). It answered after 21.0 s, once the build had merged; `main` was then the snapshot
  asked for, with `table-code.hold=true`. In an earlier attempt (22:55:44) the revert arrived
  during the merge and waited 0.8 s, with the same end state; the tick after it (22:56:17)
  committed nothing on the held table, and `main` stayed where the revert put it.
- **Dry run against an old and a new server (H2).** Against the 0.1.1 binary (on another port,
  its own data directory), `iceage revert schedfix_rc.slow --dry-run --snapshot … --api-url …`
  got 404 from `GET …/revert-plan` and stopped with "the server at --api-url is too old for
  --dry-run (it has no revert-plan endpoint); nothing was changed" (exit 1); `main` was
  unchanged. Against this branch it printed "Would restore schedfix_rc.slow to snapshot
  790840464165463676 … drops 1 snapshot(s) from main's history … nothing was changed", matching
  `GET …/revert-plan` (`discarded_snapshots: [576429619996580951]`, `foreign_snapshots: []`), and
  `main` was unchanged. `POST …/revert` with `{"dry_run": true}` answered 400 and changed nothing.

Not re-checked live: the M4 refusal of a default revert over another engine's snapshots, M2
(concurrent merges of one PR) and auto-backport; those are covered by unit tests only. The
guard records the refused sync as `integration.run` / `DENIED` / 409 (its rule for 409s), not as
a failure.

## 4. Bugs (with suggested fixes; status on `fix/scheduler-safety`)

| # | Bug | Where | Seen live | Suggested fix | Status |
|---|---|---|---|---|---|
| B1 | `auto_backport` is never read; UI and `DEPLOYMENT.md` ("Scheduler (cron, auto-backports)") and the pause hint ("auto-backports will not run") say it runs | `channels.rs:73`, `377`; `docs/DEPLOYMENT.md:26`; `web/src/utils/humanQueue.ts:177` | yes (3.10) | after each successful fast-forward in the scheduler, integrations and PR merge, call `backport_to_lts` for `auto_backport` LTS channels of that table; or remove the flag and fix the wording | Experimental, off by default. The flag now defaults to `false` (API, CLI `--auto-backport`, SQLite, Postgres). Only with `ICEAGE_AUTO_BACKPORT=1`: after a scheduled run, an integration rebuild or a PR merge, LTS channels with `auto_backport` whose CURRENT channel has that table are backported; held LTS/source tables are skipped; failures back off and alert like builds; every attempt writes audit event `channel.auto_backport`; `dual_table` rows are projected to the LTS table's columns. Tests `auto_backport_runs_after_a_merge_for_flagged_channels_only`, `auto_backport_is_off_unless_the_env_switch_is_1`, `dual_table_backport_projects_rows_to_the_v1_table_columns`; not run live |
| B2 | Downstream rebuild leaves `integ_*` branches when the build, a workflow, the fast-forward or a post-merge rule fails (all `?`) | `integrations.rs:583-606`, `632-636`, `649-652`, `665-679` | yes (13 branches) | drop the branch on every exit path, as the scheduler does (`scheduler.rs:283-285`) | Fixed: the branch is dropped on every exit. Test `downstream_failure_keeps_ingest_record_drops_branch_and_backs_off`; live 3.14 |
| B3 | A downstream failure marks the whole sync `FAILED` with `rows_ingested=0`, `snapshot_id=None` and leaves `last_run_at` unchanged, although the ingest already committed to `main`; a scheduled sync then re-runs every tick | `integrations.rs:366-401`, `446` | yes (3.4, 3.5) | record ingest and downstream separately (`ingest_status`, `downstream_errors`), set `last_run_at` once the ingest commits, and alert per failed dependent | Fixed: `downstream_status` / `downstream_errors` recorded separately; `last_run_at` set once the ingest commits. Same test; live 3.14 |
| B4 | Failures re-fire every tick, with no backoff, and the scheduler and integration alerts use `emit` (no dedup) | `scheduler.rs:275-297`, `286`; `integrations.rs:386` | yes (11 + 12 alerts in 3.5 min) | store `failures`, `next_attempt_at` per table/integration (exponential backoff, cap); use `emit_and_deliver_dedup`; resolve the alert on the next success | Fixed: per-job streak in `kv_state` (`jobfail:<job>`), backoff 1 min doubling to 1 h, one alert per streak and one recovery alert; survives restart. Tests `backoff_doubles_from_one_minute_and_caps_at_an_hour`, `one_alert_per_streak_backoff_survives_reopen_and_recovery_alerts_once`, `failing_build_backs_off_alerts_once_and_recovers`; live 3.14 |
| B5 | Health judges freshness by `main`'s snapshot time, but an unchanged scheduled run does not move `main` | `health.rs:371-381` vs `scheduler.rs:180-187` | yes (3.11) | use `max(main snapshot time, kv marker checked_at_ms)` as health does for the scheduler | Fixed as suggested. Test `unchanged_scheduled_run_counts_as_fresh_until_main_moves`; live 3.14 |
| B6 | Every scheduled run writes a snapshot (and Parquet + Puffin) before it knows whether it will commit; failed and unchanged runs leave the snapshot in table metadata forever, and IceAge has no expiry | `runner.rs:300-327`; `scheduler.rs:376-391` | yes (`flaky` 46 snapshots, `steady` 3 for 1 commit) | compare output with `main` before writing for the unchanged case; add `remove-snapshots` for snapshots IceAge created on dropped `sched_*`/`integ_*` branches | Not fixed |
| B7 | A refused fast-forward is not alerted and not logged (the tick log lists only successes) | `scheduler.rs:393-404`; `background.rs:149-167` | yes (3.6) | alert "scheduled result discarded: main moved"; log `report.errors` at `warn` | Fixed: run recorded `SKIPPED_MAIN_MOVED` (`GET /api/scheduler/runs`), one alert, `warn` log, retried next tick; after 3 in a row the table backs off. A multi-table bundle that merged some targets is recorded `PARTIAL_MAIN_MOVED`, naming what merged and what was discarded. Tests `refused_fast_forward_is_recorded_and_alerted`, `main_moved_backs_off_after_three_in_a_row`; live 3.14 |
| B8 | Concurrent writes to one table fail with `sequence number … older than last sequence number` and are not retried | `iceberg.rs:1460-1618` (no requirement, `1598`) | yes (3.6) | per-table mutex in the process; retry the commit by reloading metadata and recomputing the sequence number; add `assert-ref-snapshot-id` for writes to `main` | Fixed: every snapshot write asserts the ref at the position it read (null for a new ref); if the ref moved the write is refused (409) and nothing is committed. Retry (3 times, jitter) only for a 400 `ValidationException` sequence-number collision while the ref is unchanged; never for a 5xx. Per-table lock shared by scheduler (skips busy tables, re-checks hold and `main` after locking), PR build/merge, reverts and integration rebuilds; merges also assert the reviewed source head. Tests `snapshot_write_retries_after_sequence_number_conflict`, `commit_conflicts_are_classified_by_status_and_type`, `reviewed_fast_forward_refuses_a_branch_written_after_review`, `a_revert_after_the_scan_stops_the_build`, `busy_table_is_skipped_until_the_lock_is_free`; live 3.15. Locks are per process: two servers rely on the assertions only |
| B9 | Integrations write `main` directly: no branch, gates or hold check; the commit asserts nothing, so it can overwrite a concurrent commit | `integrations.rs:452-502`; `iceberg.rs:1598` | partly (no gate on `raw_orders`) | write to a branch, run integration-level checks, honour `table-code.hold`, fast-forward with assertion | Partly: appends assert `main` and retry; still no branch, gates or hold check |
| B10 | Post-merge auto-rollback sets `main` without asserting it is still the merged snapshot, so it can discard a write that landed in between | `hooks.rs:345-351`; `iceberg.rs:877-901` | no | add `assert-ref-snapshot-id = head` to the rollback commit | Fixed: post-merge rollback and revert assert `main`; refusal is a 409 with an audit event. A default revert (no `--snapshot`) that would drop snapshots IceAge did not write lists them and refuses unless `--force`. Preview with `GET …/revert-plan` (`iceage revert --dry-run`). Tests `rollback_with_stale_main_is_refused`, `auto_rollback_is_refused_when_main_moved_after_the_merge`, `run_revert_that_stops_partway_names_what_it_reverted`; live 3.14, 3.15 |
| B11 | `manifest.triggers` (`on_input_change`, `on_cron`, `workflows`) is parsed and ignored | `bundle.rs:98-105` | — | honour it in `scheduler.rs:149-199`, or reject it in `Manifest::validate` | Not fixed |
| B12 | `on: schedule` workflows run for every scheduled build of every table and their result is ignored; a cron under `on.schedule` is silently dropped | `scheduler.rs:300-329`; `workflows.rs:75-98` | — | filter by target; fail the run when a required workflow fails; reject or implement `on.schedule.cron` | Not fixed |
| B13 | Killing the server leaves the transform subprocess running and its temp folder (with input rows) on disk | `polyglot.rs` (host and container modes) | yes (3.9) | kill-on-drop for the child, clean temp folders at start-up, `--rm` plus a run label for containers | Fixed on Windows (job object kills children on a hard kill), stale `iceage_exec_*` folders removed at start-up, timed-out containers removed by name. Tests `hard_kill_of_the_server_kills_its_child_process`, `stale_exec_dirs_are_removed_and_others_kept`; live 3.14. Linux/macOS bare metal: a hard kill can still leave the child until its timeout |
| B14 | Fencing token is stored but never checked on writes | `state.rs:147-155` | — | pass the token into commits (snapshot summary `iceage.fencing-token`) and refuse when the lease moved, or document that the lease is advisory | Not fixed |
| B15 | Object-store sync re-reads every file under the prefix on every run; with `append` the same rows are added again | `integrations.rs:794-831`, `480-496` | not run | keep a per-integration set of ingested object keys/ETags | Not fixed |

| B16 | A bundle that lists its own target as an input changes its own input on every run, so the input-change trigger rebuilds it on every tick | `bundle.rs` (`Manifest::validate`); `scheduler.rs` (input pins) | yes (found later) | reject at validation; never count a self-pin as a changed input | Fixed: rejected by `Manifest::validate` (PR open and the scheduler's bundle check) and the scheduler ignores self-pins. Tests `manifest_reading_its_own_target_is_rejected`, `own_target_listed_as_input_is_refused_not_rebuilt`; live 3.14 |

## 5. Gaps for production, ranked by risk

Items 1–3 are largely addressed on `fix/scheduler-safety` (see the Status column in section 4):
backoff and one alert per streak, a per-table lock and commit retries within one process, and
`GET /api/scheduler/runs` with per-run status and the failure streak. "Next run" is not shown.

1. **No retries, backoff or circuit breaker** (except the post-merge hold). A broken input pages
   every tick (B4) and re-ingests every tick (B3). Highest risk because it multiplies writes and
   alerts.
2. **No per-table lock, and commits that do not retry** (B8, B9, B10). `main` is protected by the
   assertion on fast-forward only; integrations and rollbacks are not. Measured collision in 3.6.
3. **No run history for scheduled builds.** Integrations have `integration_runs`, workflows have
   `workflow_runs`; scheduled builds leave a log line, alerts and one `kv_state` key. A refused
   fast-forward is invisible (B7). There is no "last run / next run / status" per table in the API.
4. **Metadata and state growth** (B6, item 20 of the inventory). Snapshots from failed and
   unchanged runs, `asset_health_snapshots` (one row per asset per tick), alerts, deliveries and
   audit events all grow without limit, and IceAge recommends snapshot expiry it cannot do.
5. **Head-of-line blocking.** One loop runs builds, health, syncs and sunset checks in sequence; a
   slow job delays everything (3.7). Health alerts await webhook retries inside the tick.
6. **HA lease in SQLite.** One `state.db` means one host. A restart costs up to ~60 s of no
   scheduling with random instance ids (3.9). Pause is per process and not persisted.
7. **No missed-run catch-up or backfill.** Intervals missed while paused or down are dropped (3.8).
   Fine for "rebuild from current inputs"; wrong for jobs meant to run per interval.
8. **Time zones.** Cron is evaluated in UTC only (`cron.rs:406-410`). No `TZ` field, no DST rules.
9. **Secrets in scheduled jobs.** Connector credentials live in `state.db` (`credentials_json`,
   masked in the API) and are used in the server process; scheduled transforms get no secrets at
   all (inputs are staged by IceAge), which is good. Webhook URLs are not restricted to external
   hosts (`alerts.rs:425-440`), so a webhook can target internal addresses.
10. **Dependency order.** Due bundles run in catalog listing order and downstream rebuilds in BFS
    order (`lineage.rs:356-380`), so a chain can take one tick per level, and a diamond can build a
    child before one of its parents.
11. **Sandbox in dev mode.** With `ICEAGE_POLYGLOT_SANDBOX=dev` the code runs unisolated on the
    host (the log says so); the published image has no `docker` CLI (`docs/EXECUTION.md`).

## 6. Accepting existing materialized-view schedules (Starburst)

### 6.1 What Starburst documents

Read on 2026-12-21:

- **Galaxy** ([MV refresh jobs](https://docs.starburst.io/starburst-galaxy/working-with-data/query-data/schedule-jobs/mv-refresh-jobs.html)):
  `CREATE MATERIALIZED VIEW my_refresh_materialization WITH (refresh_schedule = '0 0 1 * *') AS SELECT …`.
  To remove the job without dropping the view, set `refresh_schedule` to `DEFAULT` with
  `ALTER MATERIALIZED VIEW` (the page names the statement but shows no full example). "The job
  scheduler is set to the UTC time zone by default"; the UI can pick another zone. No minimum cron
  interval is stated; the hourly UI option accepts 1-59 minutes.
- **SEP** ([materialized views](https://docs.starburst.io/latest/data-engineering/materialized-views.html), 2026.6.5 LTS):
  Hive MVs use `cron` or `refresh_interval` ("The defined interval must be greater than or equal to
  five minutes"); Iceberg MVs use `refresh_schedule`. No time zone is stated. Iceberg incremental
  refresh (`incremental_column`) is a manual `REFRESH MATERIALIZED VIEW` and needs
  `iceberg.materialized-view-incremental-column-refresh.enabled=true` in the catalog. Other
  properties: `grace_period`, `max_import_duration` (default `120m`), `failed_refresh_limit`.
- **The two pages disagree on the minimum interval:** SEP says five minutes (for Hive MVs); Galaxy
  states none for cron and allows 1-minute steps in the hourly UI. A 60-second minimum is not on
  either page. IceAge should not enforce either; it should store the expression and warn below
  five minutes.
- Neither page says **where** the schedule is stored (view metadata, storage table, or Starburst's
  own database).

### 6.2 Can IceAge read an existing MV's schedule today? No.

| Possible source | What IceAge does today | Evidence |
|---|---|---|
| Iceberg view metadata properties | Lists views and loads them, but the API returns `properties: {}` and `cron_status: null` for every view; health gives every view a fixed score of 100; the scheduler never looks at views | `routes.rs:1154-1216` (`cron_status: None` at 1213, `properties: BTreeMap::new()` at 1215); `health.rs:111-131`; `scheduler.rs:91-212` scans tables only. **Measured:** a view created with `properties: {"refresh_schedule": "0 0 1 * *"}` came back from `GET /api/catalogs/site-a/tables/sched_demo.orders_mv` with `"properties":{}` and `"cron_status":null` |
| Trino/Starburst storage-table properties | Reads table properties only for `table-code.hold`; nothing looks for MV markers | `iceberg.rs:205-210` |
| A `CREATE MATERIALIZED VIEW … WITH (refresh_schedule=…)` file in a bundle or git repo | A `sql` bundle holds a `SELECT` with `{{alias}}` inputs; schedule comes only from `manifest.json` | `bundle.rs:119-151` |

What does exist: a 5-field cron parser that already accepts every Starburst example
(`cron.rs:248-406`), plus `@macros`, `rate()` and AWS `cron()`.

### 6.3 Prototype (scratch only, not in the repo)

A 70-line program outside the repository, linked to `iceage-core`, reads a schedule from a view's
`loadView` JSON or from a DDL file and runs it through `iceage_core::cron::status`. **Measured
output** (evaluation time fixed at 2026-12-21 20:00 UTC):

```
view-properties: refresh_schedule="0 0 1 * *" -> parsed ok; next_fire(UTC)=2027-01-01T00:00:00+00:00 eventbridge=cron(0 0 1 * ? *)
ddl: my_refresh_materialization refresh_schedule="0 0 1 * *" -> parsed ok; next_fire(UTC)=2027-01-01T00:00:00+00:00
ddl: sep_hive.sql: no CREATE MATERIALIZED VIEW ... refresh_schedule     (SEP Hive uses `cron = '30 2 * * *'`)
expr "*/5 * * * *"      -> ok, eventbridge cron(*/5 * * * ? *)
expr "30 9 * * 1,3,5"   -> ok, eventbridge cron(30 9 ? * 2,4,6 *)   (EventBridge numbers Sunday as 1)
expr "0 0 * * MON-FRI"  -> ok
expr "0 0 L * *"        -> REJECTED: invalid cron value: "L"
expr "0 0 0 1 * ?"      -> REJECTED: cron expression requires 5 fields, got 6
```

So parsing is solved for the documented examples. `L`, `W`, `#` and 6-field (seconds) forms are
not supported and must be reported, not guessed. The view in this test was created by hand with
that property; **whether Starburst writes `refresh_schedule` into Iceberg view properties was not
checked** and needs a real Starburst cluster.

### 6.4 Design: non-blocking import (idea, not built)

Principle: foreign writers are allowed, not blocked. Importing a schedule never stops Starburst
from refreshing; IceAge only takes over when the owner switches Starburst's schedule off.

**Sources, in order of trust**

1. A checked-in DDL file (`*.sql` with `CREATE MATERIALIZED VIEW … WITH (refresh_schedule|cron|refresh_interval = …)`)
   found when packaging a bundle or reading a git repo. Reliable and reviewable.
2. Iceberg view properties from `loadView` (`refresh_schedule`, `cron`). Only if a real Starburst
   is shown to write them.
3. Storage-table properties or snapshot summaries, if Starburst/Trino are shown to write them.
4. Manual registration: `POST /api/imported-schedules {view, expr, tz, source}` for when none of
   the above is available.

**Record** (new table, also needed for native runs): `scheduled_jobs(id, catalog_id, asset_fqn,
source_kind native|imported, source_ref, expr, tz, mode observe|own, failures, next_attempt_at,
last_run_id, last_status, foreign_schedule_seen_at)`, plus a `scheduled_runs` table shared with
native cron so both get the same run history, retry and backoff, under the same lease.

**Normalise**: keep the raw expression; parse with `cron.rs`; store `tz` (default `UTC`, per the
Galaxy page; SEP is silent, so ask on import). Until `cron.rs` supports zones, convert only fixed
offsets and refuse zones with DST, saying why. Warn under five minutes.

**Modes**

| | `observe` (default on import) | `own` |
|---|---|---|
| Who refreshes | Starburst | IceAge: `sched_*` branch → gates → fast-forward → post-merge rules |
| IceAge writes | nothing to the catalog | the target table, like any scheduled build |
| UI | schedule, next fire, "refreshed by Starburst", freshness of the storage table against the schedule | same as native cron |
| Health | freshness: expected fire vs storage-table snapshot time; alert when Starburst stops refreshing | as native |
| Code | none needed | a bundle the owner reviewed: the MV `SELECT` is Trino SQL; IceAge `sql` bundles run Spark SQL, so it needs translating or an engine that speaks Trino |

**Never both refresh** (checked every tick, before any `own` run):

1. To enter `own`, the owner must confirm the Starburst schedule is off (`ALTER MATERIALIZED VIEW …
   SET PROPERTIES refresh_schedule = DEFAULT`, per Galaxy's wording). IceAge re-reads the source; if
   the schedule is still visible, it stays in `observe` and says why.
2. Each tick in `own`, re-read the source. If a foreign schedule reappears, or the target gets a
   snapshot IceAge did not write (`find_code` → `UnmanagedWrite`, `iceberg.rs:1182-1184`), switch
   back to `observe`, raise one alert, and do not write. The foreign writer wins; nothing is
   blocked.
3. The fast-forward assertion already stops IceAge from overwriting a Starburst refresh that lands
   mid-run (measured in 3.6 for PR merges).

**Open questions** (need a Starburst cluster): where the schedule and the MV's freshness state are
stored; whether Starburst considers the MV stale after a refresh it did not run (if so, `own` should
write a separate table and the MV be replaced by a plain view); how `REFRESH` interacts with an
IceAge branch on the storage table.

## 7. If scheduled jobs ran as Kubernetes Jobs (touchpoints only)

Another branch (`feat/kubernetes`) is building a Kubernetes executor; this is the list of places it
meets the scheduler, not a design.

- **Where code runs:** the `match manifest.kind` in `runner.rs:211-278` (called from
  `scheduler.rs:251-273`, `integrations.rs:584-606`, PR builds in `pr.rs`, reproduce in
  `hooks.rs:278-302`). Gates, the branch write, Puffin attach and the fast-forward stay in IceAge.
- **The loop waits for each build** (`scheduler.rs:214`). With remote jobs it should submit, record
  `run_id`, and pick up results on a later tick; that needs the `scheduled_runs` table (gap 3) and
  makes overlap possible, so it also needs a per-table lock (gap 2).
- **Idempotency:** use `run_id` as the Job name so a restarted leader re-attaches instead of
  starting a second run; today a restart leaves the child running (B13). `ownerReferences` /
  `ttlSecondsAfterFinished` handle clean-up.
- **Timeouts and retries:** `activeDeadlineSeconds` replaces `polyglot.rs:24` (30 s); keep
  `backoffLimit: 0` and let IceAge own retry/backoff (B4) so the two do not multiply.
- **Lease and fencing:** a new leader must not commit results of a Job started by an old leader
  without checking; B14 (fencing token unused) matters once Jobs outlive the leader.
- **Secrets:** connector credentials are read in the server process today
  (`integrations.rs:1060`, `1459`, `1504`). If syncs move into Jobs, they need Kubernetes Secrets,
  not values copied from `state.db`. Transforms need none (inputs are staged by IceAge).
- **Staging:** inputs are written to a local temp folder today; Jobs need an object-store run
  prefix (`_iceage/runs/<run_id>/in|out`, see `docs/EXECUTION.md` section 3.2).
- **Status in the UI:** `/api/scheduler/status` reports only the loop; Jobs need per-run status and
  logs.

## 8. Measured versus idea

**Measured** (section 3 and 6.3): cron builds, input triggers, skip-if-unchanged, object-store
sync with downstream rebuild, post-merge rollback + hold, failure re-firing and alert/branch/snapshot
growth, webhook retry timing, PR-vs-scheduler collisions and a refused fast-forward, pause/resume
without catch-up, lease takeover time after restart, pause lost on restart, orphaned child
process, auto-backport not firing, manual backport, the false freshness breach, view properties not
surfaced, and the cron parser on Starburst examples. One machine, the native (no Spark Connect)
path, Python in dev mode, a private REST catalog.

**Read from the code, not run:** Postgres/MySQL/HTTP connectors, workflow handling, `triggers`
being ignored, rollback without assertion, fencing unused, append re-ingest, BFS order, webhook
host validation, retention.

**Measured on `fix/scheduler-safety`** (section 3.14): sync with a failing downstream rebuild,
backoff and alert streaks for a table and an integration, a refused fast-forward, a refused
revert, the revert default target, a self-reading bundle refused, a hard kill on Windows,
freshness of an unchanged table, and a pause kept across a restart.

**Idea only:** section 6.4, section 7, and the fixes in section 4 whose Status is "Not fixed".
