# Branches, merges and LTS releases: what Iceberg looks like at each step

This guide walks one table, `mart.orders_revenue`, through a release. At every step it shows the
Iceberg refs (branches and tags) and snapshots, so you can see what IceAge actually changed in the
table metadata.

Everything below was recorded from a real run of `iceage demo seed-multibranch` against the
quickstart stack (Iceberg REST fixture 1.10.1, MinIO, LakeSail 0.8.0) on 21 December 2026.
Snapshot ids are shortened to their last four digits.

Two Iceberg facts to keep in mind:

- A **snapshot** is an immutable version of the table. Every write makes a new one, with a parent.
- A **ref** is a name that points at a snapshot. A *branch* ref can move; a *tag* ref never does.
  `main` is just the branch that plain `SELECT * FROM mart.orders_revenue` reads.

Merging in IceAge is a fast-forward. It moves the `main` ref to the snapshot the branch points at.
It never rewrites data files, so it is a metadata commit that takes milliseconds.

## Step 0: Seed

```bash
iceage --api-url http://127.0.0.1:18095 demo seed-multibranch
```

```text
snapshots: 7725 (v1, no parent) -> 8162 (parent 7725) -> 0507 (parent 7725)

branch main                -> 7725   v1.0.0: day, orders, revenue
tag    release_v1_0        -> 7725   frozen forever
branch lts_v1              -> 7725   what the v1-lts channel promises
branch feat_v2_enrichment  -> 8162   v2.0.0: adds avg_order_value
branch hotfix_bad_nulls    -> 0507   writes NULL revenue on purpose

PR #1  READY    feat_v2_enrichment   approvals: [release-reviewer]
PR #2  BLOCKED  hotfix_bad_nulls     not_null(revenue) failed
```

```mermaid
flowchart LR
    s7725["7725 · v1 (day, orders, revenue)"]
    s8162["8162 · v2 adds avg_order_value"]
    s0507["0507 · NULL revenue"]
    s7725 --> s8162
    s7725 --> s0507
    main(["main"]) -.-> s7725
    tag(["tag release_v1_0"]) -.-> s7725
    lts(["lts_v1"]) -.-> s7725
    feat(["feat_v2_enrichment · PR #1 READY"]) -.-> s8162
    hot(["hotfix_bad_nulls · PR #2 BLOCKED"]) -.-> s0507
```

What to notice:

- Both branches were built from the same v1 snapshot and wrote their own snapshots. Readers of
  `main` saw neither. This is how IceAge isolates work: each PR builds on its own branch.
- The hotfix branch ran its quality gates on its own snapshot and failed. The bad rows exist only on
  `hotfix_bad_nulls`, and nothing in `main` points at them.
- The seed also sets the table guardrail `table:mart.orders_revenue` with signed bundles, passing
  gates, approval for schema changes, and `require_independent_approver: true`.

## Step 1: Review

`iceage pr show 1` (or the Pull Requests tab) shows what would change before anything moves:

- code diff of `manifest.json` and `query.sql` (version 1.0.0 to 2.0.0)
- schema diff: `avg_order_value` added, `double`, not breaking
- row diff computed with `EXCEPT ALL` between `main` and the branch
- guardrail verdict

The author cannot approve their own PR:

```text
POST /api/prs/<id>/approve  {"approver": "iceage-release-bot"}
403 self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve
    their own PR (require_independent_approver is enabled)
```

With an API token, approvals are always recorded under the token's subject. Naming a different
approver in the request is refused, so nobody can approve on someone else's behalf.

CI (`iceage-data-ci`) runs when each PR opens. On PR #1 it passes and notes "awaiting review",
because a missing approval is a review that hasn't happened yet, not a failed check. On PR #2 it
fails on the quality gate.

Outside the PR flow, `POST …/branches/{branch}/fast-forward` is an Admin-only break-glass action.
It is refused while the branch has an open PR, so the quarantined hotfix cannot be pushed onto
`main` that way either.

## Step 2: Merge, and what is refused

```bash
iceage pr merge 2     # refused
iceage pr merge 1     # merged
```

```text
PR #2: GUARDRAIL_BLOCKED quality gates failed: mart.orders_revenue: not_null(revenue)

branch main                -> 8162   moved from 7725 (fast-forward)
tag    release_v1_0        -> 7725
branch lts_v1              -> 7725
branch hotfix_bad_nulls    -> 0507   still quarantined
```

`feat_v2_enrichment` is deleted after the merge. Its snapshot 8162 is now on `main`. No data file
was copied. `release_v1_0` and `lts_v1` still point at 7725, so the exact v1 table is still
queryable:

```sql
SELECT * FROM mart.orders_revenue VERSION AS OF 'release_v1_0';
SELECT * FROM mart.orders_revenue VERSION AS OF 'lts_v1';
```

To undo the merge, revert `main` to 7725. That restores both the rows and the code bundle attached
to that snapshot:

```bash
iceage revert mart.orders_revenue --snapshot <id of 7725>
```

## Step 3: Keep old dashboards working (the LTS channel)

The seed also creates two release channels for the table, the same way software ships an LTS line
next to the current one:

| Channel | Tier | Backed by | Who reads it |
| --- | --- | --- | --- |
| `v1-lts` | LTS, sunset 2027-06-01 | view `mart.orders_revenue_v1_lts` | `looker:cfo_daily_revenue` (ON_LTS), `tableau:regional_ops` (DUAL_READING), `dbt:finance_close_mart` (MIGRATED) |
| `v2-current` | CURRENT | `main` | new work |

After the merge, `main` has four columns. A backport refreshes the LTS view from `v2-current`, but
only with the columns the LTS line promised. IceAge reads them from the schema of the snapshot that
`lts_v1` points at.

```bash
iceage channels backport <v1-lts channel id>
```

```text
main table schema   : day, orders, revenue, avg_order_value
v1-lts view columns : day, orders, revenue
view SQL            : SELECT `day`, `orders`, `revenue` FROM mart.orders_revenue
```

Querying the view through LakeSail returns the latest rows in the v1 shape:

```text
columns: day, orders, revenue
2026-12-18  2  400.0
2026-12-19  2  600.0
2026-12-20  2  1000.0
```

So the CFO's Looker dashboard keeps working on fresh data without anyone editing it. If a v2 change
ever drops or renames a v1 column, the backport fails and records the error instead of quietly
changing the view.

### Who still reads v1?

Each consumer reports reads with a heartbeat, so the channel always knows who would break at sunset:

```bash
iceage channels heartbeat <channel id> --consumer looker:cfo_daily_revenue
iceage channels consumers <channel id>
iceage channels mark-migrated <channel id> --consumer looker:cfo_daily_revenue
```

The channel tracks reads in the last 24 hours, the share of consumers migrated, and the days left
to sunset. `iceage channels retire` refuses while a consumer is still `ON_LTS`, unless you pass
`--force`. The sunset policy controls what happens near the date: `WARN_ONLY`,
`BLOCK_NEW_CONSUMERS` or `HARD_BLOCK`.

Backing modes:

- `compat_view`: a view over `main` that projects the LTS columns. The default, and what the demo uses.
- `iceberg_branch`: consumers read a pinned branch, such as `VERSION AS OF 'lts_v1'`.
- `dual_table`: a separate physical table, written on each backport.

## Step 4: Store the whole deployment in a git branch

Catalogs, storage routes, guardrails, workflows, release channels, role bindings and public signing
keys export as YAML to a git branch:

```bash
iceage gitops export --repo gitops-demo-repo --branch deploy/prod
```

```text
deploy/prod
├── iceage-deployment.yaml
├── SECRETS_TEMPLATE.env.example     ICEAGE_SECRET_* placeholders, no values
├── inventory/table-refs.yaml        branches and tags per table
├── manifests/site-a/mart.orders_revenue.json
└── workflows/iceage-data-ci.yaml
```

Secrets are never written. Each one becomes a placeholder such as
`ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY`. Private signing keys stay on the machine.

To restore into an empty instance, check out the branch and import it:

```bash
git -C <repo> worktree add ../restore deploy/prod
iceage gitops import --dir ../restore --dry-run   # create=3 update=0 unchanged=7
iceage gitops import --dir ../restore
```

The import reports which secret placeholders are missing from the environment. It changes the
control plane only. Table data stays in object storage, and the restored instance reads the same
Iceberg catalogs.

## Step 5: Check the audit trail

Every state-changing call is appended to a SHA-256 hash chain:

```bash
curl -s http://127.0.0.1:18095/api/audit-events/verify
# {"valid":true,"total_events":6,"checked_events":6,"head_hash":"32ee…"}
```

Editing or deleting a past event breaks the chain, and `verify` names the first broken event.

Refused approvals, merges and fast-forwards are recorded too, with outcome `DENIED` and the reason.
From the run above:

```text
SUCCESS  channel.backport     200
SUCCESS  pr.merge             200
DENIED   pr.merge             422   hotfix: not_null(revenue) failed
DENIED   branch.fast_forward  409   hotfix_bad_nulls belongs to open PR #2
DENIED   pr.approve           403   author tried to approve their own PR
SUCCESS  demo.seed_multibranch 200
```

## Not covered yet

- Refused approvals, merges and fast-forwards are written to the chain with outcome `DENIED`.
  Refusals on other endpoints are only returned to the caller.
- Merges are fast-forward only. If `main` moved after the branch was cut, the merge is refused
  ("base snapshot … is stale"), and the PR branch must be rebuilt from the new `main`.
- The demo runs against the Iceberg REST fixture and MinIO. AWS S3 Tables and Glue have not been
  tested. See [ARCHITECTURE.md](ARCHITECTURE.md#7-byoc-deployment-across-aws-azure--gcp--honesty-matrix).
