# Checking downstream before an upstream merge: live runs, no model

Measured on 23 December 2026 on one Windows workstation, with the build that removed the built-in
model agents. No model was configured or called. The script and its raw output format are in
[`experiments/downstream/`](../../experiments/downstream).

## Setup

- **Data stack:** the staged stack from the FDE pilot: MinIO, the Apache Iceberg™ REST fixture
  (SQLite-backed, with `catalog-busy.override.yml`) and LakeSail. One IceAge server, with the
  scheduler scoped to the run's namespaces and ticking every 15 s.
- **Tables:** the producer's `stage.payments_clean` and the pilot's five consumer tables that read
  it: `mart.segment_daily` (join and aggregate), `mart.payments_mirror` (`SELECT *`),
  `mart.customer_ltv`, `mart.usd_daily` and `app.refunds_daily`.
- **Scenario S4:** the upstream PR stores `amount` in cents. The name and type stay the same, so
  schema checks pass. Without a check, all five tables publish values 100 times too large.
- **People:** a consumer engineer runs the check and writes the fixes by hand. Two people approve.
  An agent token (role Engineer, marked as an agent) tries to merge each fix.
- **Data check:** every `main` snapshot of every consumer table is read back. A snapshot whose
  largest money value is more than 10 times that of the table's first snapshot is counted as wrong
  (`verify_snapshots.py`).

## Run 1: the upstream merges (`s4dcr7`)

| Step | Result |
| --- | --- |
| Built-in agent routes | `GET /api/agents` returns 404: not in this build |
| `POST /api/prs/7/check-downstream` | 200 in 2.5 s. 5 of 5 tables checked, all `changes_values` (28, 238, 952, 84 and 28 rows differ). 5 notices, each `holds: true` |
| The same check again | 5 older notices superseded; 5 open, one per table |
| Agent token imports GitOps config | 403 |
| A person checks in fixes for 4 tables, pinned to PR 7's snapshot and naming the notices (`app.refunds_daily` left without a fix on purpose) | 4 PRs built; each shows its pin as waiting on `pr_7` |
| Agent token merges a fix | 403, for each of the 4 |
| A person approves and merges a fix before the upstream | 409 ("inputs pinned to snapshots that are not on main"), for each of the 4 |
| The upstream PR merges, then nobody touches the fixes for 90 s | Every scheduler tick (6 in the window) logged "kept last good data while an upstream change waits for its fix" for the 5 tables |
| Each fix: `update-branch`, two approvals, merge | All 4 merged (200); their notices resolved |
| 45 s more | `app.refunds_daily` still waited on every tick: its notice stayed open, and it kept its last good data |
| Audit chain | Valid, 77 events |

Published snapshots (largest money value):

| Table | Before the change | After | Wrong snapshots |
| --- | ---: | ---: | ---: |
| `mart.segment_daily` | 5,558.65 | 5,558.65 (fix merged) | 0 |
| `mart.customer_ltv` | 2,563.58 | 2,563.58 (fix merged) | 0 |
| `mart.usd_daily` | 9,657.86 | 9,657.86 (fix merged) | 0 |
| `mart.payments_mirror` | 499.58 | 499.58 (fix merged) | 0 |
| `app.refunds_daily` | 768.27 | no new snapshot (no fix) | 0 |

## Run 2: the upstream PR is closed instead (`s4dxr7`)

| Step | Result |
| --- | --- |
| Check, notices, fixes and refusals | As in run 1 (check took 1.7 s) |
| The producer closes PR 7 | All 5 notices released at once, each with an alert "Upstream change will not land", `holds: false` |
| A person merges each fix | 409: the pinned snapshot is orphaned (on no branch and not on `main`) |
| 60 s wait | No consumer table published a new snapshot. 0 wrong snapshots |
| Audit chain | Valid, 63 events |

## What this shows, and what it does not

- The before-merge check, the notices, the pinned fixes, the merge refusals and the wait work
  together live with no model: no consumer table published a wrong value in either run, and a
  table without a fix kept its last good data.
- One run per case, one scenario (S4), five tables. The fixes were written by a person who knew
  the answer.
- Not run live: a table whose canary cannot run (rated `unclear`, which holds), more tables than
  `max_tables` (listed in `not_checked`, not held), and the S1 rename. They are covered by unit
  tests (`crates/iceage-ops/src/downstream.rs`, `crates/iceage-server/src/guard.rs`) and, for S1,
  by the agent runs on the `experimental/agents` branch.
- The check took 1.7 to 2.5 s for five small tables on this machine. Its cost grows with the
  number of downstream tables and their size; that has not been measured.
