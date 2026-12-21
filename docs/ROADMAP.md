# IceAge roadmap

**Everything in this file is a plan, not a result.** Nothing below has been built, run or measured
unless it is listed under "Builds on", which describes what exists in v0.1.0 today. Property names,
branch names and endpoints written for planned features are proposals and may change.

What has actually been run is recorded in [ARCHITECTURE.md](ARCHITECTURE.md) (section 7) and
[BRANCHES_AND_RELEASES.md](BRANCHES_AND_RELEASES.md).

Vocabulary used below:

- **Snapshot**, **branch**, **tag**: Iceberg's own objects. A branch or tag is a *ref* in table
  metadata that points at a snapshot.
- **Code bundle**: the signed tarball (`manifest.json` plus SQL, WASM or script) that IceAge stores
  as a `rustlake-table-code-v1` blob in a Puffin file next to each snapshot it writes.
- **Pinned inputs**: the snapshot ids of every input table a build read. They are recorded in the
  Puffin blob properties (`inputs`) and the snapshot summary (`table-code.inputs`), together with
  `table-code.sha256`, `table-code.version` and `table-code.run`.
- **Data PR**: a build of new code onto its own Iceberg branch, reviewed with a code diff, a schema
  diff and an `EXCEPT ALL` row diff, gated by quality checks and guardrails, and merged by
  fast-forwarding `main`.
- **Release channel**: a named line such as `v1-lts` or `v2-current`, with a consumer roster,
  heartbeats and a sunset policy.

---

## 1. Next features

In priority order.

### 1.1 Fair-input data experiments (offline A/B)

A data engineer has two or three candidate versions of a transformation and wants to know which is
better before anyone reviews a PR. They want every candidate to run on exactly the same input data,
so that any difference in the output comes from the code and not from new rows arriving between
runs. IceAge would build a control (the code on `main`) and N treatments, each on its own branch,
all pinned to the same input snapshot ids. The result page would show, per arm: a keyed diff
against the control when the manifest declares a `primary_key` (rows changed, added and removed by
key, with samples), falling back to the `EXCEPT ALL` multiset diff when it does not; deltas for
declared metrics (for example `SUM(revenue)`, null rate, distinct customers); PSI (population
stability index) drift per column against the control; and run cost (wall time, rows written,
bytes written). A "Promote winner" action would open an ordinary data PR from the winning branch,
so the winner still goes through gates, guardrails and approvals. The losing branches would be
dropped when the experiment closes.

- **Iceberg mechanism.** One branch per arm (proposed names `exp_<id>_control`, `exp_<id>_t1`, …),
  each written with the same `table-code.inputs` pins. Proposed snapshot summary properties
  `iceage.experiment.id` and `iceage.experiment.arm` so any engine can tell which arm a snapshot
  belongs to. Each arm's bundle stored in Puffin as today. Row and byte counts come from the
  standard summary fields (`added-records`, `added-files-size`). The primary key could also be read
  from the schema's `identifier-field-ids` when the table declares one.
- **Builds on.** PR branch builds; the existing `iceage pr ab` command, which already creates A/B
  branches; `reproduce_snapshot`, which re-runs a snapshot's code on its recorded pinned inputs;
  the `EXCEPT ALL` row diff. v0.1.0 already rebuilds `main`'s code on the PR's pinned inputs when
  they differ, so a PR's row diff excludes input drift. Experiments generalise that from one
  candidate to N.
- **Status: planned**

### 1.2 Semantic-version enforcement, automatic tags and release notes

A table owner wants the version number in `manifest.json` to mean something to consumers. A
breaking schema change (drop, rename, type narrowing, nullable to required) would require a major
bump; an additive change (new nullable column) a minor bump; a logic-only change with an identical
schema a patch bump. The PR would fail its version check when the bump is too small. On merge,
IceAge would create the tag `release_vX_Y_Z` on the merged snapshot and generate release notes from
the code diff, schema diff, row diff summary, gate results and approvals.

- **Iceberg mechanism.** Schema comparison between the base and head snapshots' schema ids; an
  Iceberg tag ref per release (tags never move); the notes stored as a Puffin blob or as a summary
  property pointing at them, so the notes travel with the table.
- **Builds on.** The schema diff and its breaking/non-breaking flag already computed for every PR;
  `table-code.version`; the `release_v1_0` tag created by the demo seed.
- **Status: planned**

### 1.3 Consumer-driven contract tests

A dashboard owner wants to state what they rely on ("`revenue` is never null", "every day in the
last 30 days has a row", "`region` only takes these five values") and have the producer's PRs fail
when that stops being true. Consumers would register SQL assertions against a table or a release
channel. Every producer PR would run all registered assertions on the PR branch, and a failing
assertion would block the merge and name the consumer whose assertion broke.

- **Iceberg mechanism.** Assertions run against the PR branch (`… VERSION AS OF '<branch>'` or the
  engine's branch syntax). Results attached to the PR, and optionally recorded in the head
  snapshot's summary (`iceage.contracts.passed`, `iceage.contracts.failed`).
- **Builds on.** Quality gates and guardrails that already block merges; the consumer roster on
  release channels; CI workflows triggered on `pull_request`.
- **Status: planned**

### 1.4 A real LTS code line

Today the `v1-lts` channel is a view that re-projects the v1 columns from `main`, and the
`iceberg_branch` backport mode projects the v1 columns from `main`'s snapshot. Neither runs the v1
code. A team that must keep v1 *logic* (not just v1 columns) would want the v1 bundle to keep
running on the `lts_v1` branch on fresh inputs, on its own schedule. Fixes to v1 would be opened as
v1.0.x patch PRs against `lts_v1`, reviewed and merged like any other PR, without touching `main`.

- **Iceberg mechanism.** The `lts_v1` branch advances with its own snapshots, each carrying the v1
  bundle in Puffin and its own pinned inputs. Backport PRs target `lts_v1` instead of `main`.
- **Builds on.** The `lts_v1` branch and `release_v1_0` tag from the seed; the `pinned_bundle_sha256`
  field on release channels; the scheduler; the PR merge path.
- **Status: planned**

### 1.5 Canary releases

A table owner wants to move a few consumers to a new version first and move everyone else only if
nothing goes wrong. The first version would use per-consumer views: some consumers read a view that
points at the candidate snapshot, the rest read `main`. If a gate or a declared metric fails during
the canary window, IceAge would point those views back automatically. A later version would serve
an Iceberg REST catalog facade from IceAge itself, so that a consumer's `loadTable` call can be
answered with the candidate or the stable metadata. The facade would also give real consumer
capture (who loaded which table and ref, and when) instead of today's self-reported heartbeats.

- **Iceberg mechanism.** Iceberg views per consumer, pinned with `VERSION AS OF` a snapshot or
  branch; later, the REST catalog `loadTable` and `loadView` endpoints served by IceAge in front of
  the real catalog.
- **Builds on.** View creation for `compat_view` channels; the consumer roster; rollback with hold;
  gates and alerts.
- **Status: planned**

### 1.6 Data bisect with code-versus-input blame

When a number on a dashboard is wrong, an engineer wants to find the first snapshot where it went
wrong and know whether a code change or an input change caused it. IceAge would walk the snapshot
history, evaluate a user-supplied check on each snapshot (binary search), and for the first bad
snapshot re-run two builds: the old code on the new inputs, and the new code on the old inputs. The
answer would read "caused by code change 1.3.0 → 1.4.0", "caused by new rows in `raw.orders`
snapshot …", or "both".

- **Iceberg mechanism.** Time travel by snapshot id; `table-code.inputs` and the Puffin bundle on
  each snapshot supply the exact code and inputs; rebuilds go to throwaway branches.
- **Builds on.** `reproduce_snapshot`; the commit DAG behind `iceage log`.
- **Status: planned**

### 1.7 Consumer pages and sunset notifications

A consumer wants one page listing what they read, which channel and version, when it sunsets and
what changed recently. A producer wants consumers warned before a sunset without writing the emails
themselves. IceAge would send notices at T-90, T-30 and T-7 days to each consumer's stored contact
channel (email, Slack webhook or generic webhook), and record each notice in the audit log.

- **Iceberg mechanism.** None new; this reads channel and roster state.
- **Builds on.** Consumer roster, heartbeats, sunset dates and policies; HMAC-signed alert webhooks.
- **Status: planned**

### 1.8 "Revert PR"

An on-call engineer wants one action that undoes a merged PR. IceAge would roll back the
snapshot(s) that PR introduced on every target table, set the hold flag, and open a record (a
revert PR in `MERGED` state) linking to the original, so the history shows what was undone and why.

- **Iceberg mechanism.** `rollback_to_snapshot` (moving `main` back to the PR's base snapshot) per
  target; `table-code.hold`.
- **Builds on.** `iceage revert`; the PR's stored base snapshots; the audit log.
- **Status: planned**

### 1.9 Required reviewers per table or namespace

A platform team wants finance tables to need an approval from the finance data team, the way
CODEOWNERS works for code. Rules would map table or namespace patterns to required reviewer groups,
and a PR touching a matching table could not merge without them.

- **Iceberg mechanism.** None new; this is a guardrail evaluated at merge time.
- **Builds on.** Guardrails, `require_independent_approver`, roles and API token identities;
  GitOps export of guardrails.
- **Status: planned**

### 1.10 Role-aware UI

A Viewer should not see Merge, Approve or Fast-forward buttons that will only return 403. The UI
would read the caller's role and hide or disable actions it cannot perform, with a short reason.

- **Iceberg mechanism.** None.
- **Builds on.** RBAC (Viewer, Engineer, Approver, Admin) and the server-side checks, which stay the
  real enforcement.
- **Status: planned**

### 1.11 Information-architecture consolidation

The UI has grown one page per feature. It would be regrouped into about six top-level sections:
**Home** (status and what needs attention), **Data** (catalogs, tables, history, lineage),
**Changes** (PRs, experiments, CI runs), **Releases** (tags, channels, consumers, sunsets),
**Health** (asset health, alerts, schedules) and **Admin** (access, keys, guardrails, GitOps,
audit).

- **Iceberg mechanism.** None.
- **Builds on.** The existing pages, which would move rather than be rewritten.
- **Status: planned**

---

## 2. Production-readiness gaps

These are the things that stop IceAge v0.1 from being run as a shared production service today.

- **No SSO.** OIDC settings are read from the environment and reported by the API, but OIDC tokens are
  not verified. Authentication today is personal access tokens (`iceage_pat_…`) and, in dev mode,
  identity headers that anyone can set. Since v0.1.1, dev mode refuses to start on a non-loopback
  address unless `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` is set.
- **No TLS in the binary.** TLS must be terminated by a reverse proxy in front of IceAge.
- **Single replica only.** All state, including the scheduler lease, is in one SQLite file.
  `ICEAGE_DATABASE_URL` is only parsed and probed. High availability needs a Postgres
  implementation of the state store (`StateDb`). Until then, run exactly one replica.
- **Not tested on AWS.** Only MinIO, the Iceberg REST fixture, LakeSail 0.8.0 and Cloudflare Basin
  Catalog with R2 have been tested. No soak test has been run on AWS S3 Tables or Glue, Azure or GCP.
- **Secrets and audit at rest.** Catalog and route secrets are stored in plain text in the SQLite
  state database, and the audit hash chain is unkeyed with no external anchor, so anyone who can
  write that file can rewrite it.
- **Cloud KMS signing not implemented.** `aws_kms` and `gcp_kms` are listed as key providers but have
  no signer. The HashiCorp Vault transit signer is implemented but has not been run against a live
  Vault.
- **No upgrade path.** There is no documented migration between IceAge versions, for either the
  SQLite schema or the metadata IceAge writes into tables.
- **No metrics endpoint.** There is no Prometheus `/metrics`; operators have logs and the health
  pages only.
- **Multi-table merges are not atomic.** A PR across several tables moves each table's `main` in
  turn, with rollback if a post-merge check fails. It is not one atomic catalog transaction, so a
  reader can briefly see some tables merged and others not.

---

## 3. How IceAge relates to other tools

Several mature projects already bring version control and CI ideas to data. IceAge overlaps with
each of them and is much smaller and younger than all of them. The descriptions below come from each
project's documentation, linked.

**lakeFS.** lakeFS versions files in existing object storage (S3, Azure Blob, GCS, S3-compatible
stores) with branches, commits and merges, and creating a branch is a zero-copy metadata operation
([docs](https://docs.lakefs.io/)). Its Actions run `pre-commit` and `pre-merge` hooks (Lua, webhook
or Airflow) as quality gates in a write-audit-publish flow, and a failed `pre-merge` hook blocks the
merge into `main` ([hooks guide](https://docs.lakefs.io/guides/hooks/), which the
[CI/CD use-case page](https://docs.lakefs.io/understand/use_cases/cicd_for_data/) redirects to).
IceAge's PR gates play the same role. The difference is the layer: lakeFS versions objects under a
repository and works for any file format, while IceAge uses Iceberg's own branches and tags inside
each table's metadata and has no repository of its own.

**Project Nessie.** Nessie is an Iceberg catalog that adds branches, tags and commits across the
whole catalog; every Iceberg transaction becomes a Nessie commit, and branches can be merged or
cherry-picked ([Iceberg docs](https://iceberg.apache.org/docs/1.9.0/nessie/)). Work on a branch
merged into `main` gives what the page calls loosely coupled transactions across tables, and the
page notes this is not a true multi-table transaction. Nessie's catalog-level commits are the
cleaner answer to IceAge's multi-table merge gap (section 2). IceAge speaks the Iceberg REST
API (tested with the Apache REST fixture and Cloudflare Basin Catalog) and uses per-table refs instead, and adds the code, review and release layer on top.

**dbt.** dbt model contracts check column names and types, and model versions let a producer ship
a breaking change as a new version while consumers pin `ref('model', v=1)`; `latest_version`
controls what an unpinned `ref` resolves to, and `deprecation_date` sets the migration window for
an old version ([model versions](https://docs.getdbt.com/docs/mesh/govern/model-versions)). This is
the closest idea to IceAge's LTS channels and to the planned semantic-version checks. dbt manages
versions in the project's code and builds separate relations per version; IceAge records the
release line in Iceberg refs and views, tracks which consumers still read the old line, and refuses
to retire it while they do. IceAge runs dbt projects through its `dbt-iceage` plugin rather than
replacing dbt.

**SQLMesh.** A SQLMesh plan summarises the difference between local code and a target environment
before anything runs, and classifies each change as breaking, non-breaking or forward-only, which
decides what gets backfilled. Environments are sets of references to model variants, so promotion
is mostly swapping references ([plans](https://sqlmesh.readthedocs.io/en/stable/concepts/plans/)).
`sqlmesh table_diff` gives a schema diff and a row diff joined on the model's grain
([table diff guide](https://sqlmesh.readthedocs.io/en/stable/guides/tablediff/)). IceAge's PR review
and the planned keyed diff and semantic-version checks cover similar ground. SQLMesh keeps its state
in its own tables and works across many warehouses; IceAge is Iceberg-only and puts its record into
the table's own metadata.

**Datafold.** Datafold compares data built from a PR branch with production data and posts a
summary of value-level differences, plus the downstream assets that may be affected, as a comment
on the pull request ([how it works](https://docs.datafold.com/deployment-testing/how-it-works.md);
the page notes this CI testing is part of Datafold Classic). IceAge's PR row diff does the same job
inside its own PR view. Datafold works with an existing git host and CI system and many warehouses;
IceAge is the PR system itself and only diffs Iceberg tables.

**Bauplan.** Bauplan versions a lakehouse with branches, commits, tags and atomic merges, and runs
every writing job on a temporary branch that is merged only if every step succeeds
([catalog and branches](https://docs.bauplanlabs.com/concepts/catalog-and-branches), which the
[git-for-data page](https://docs.bauplanlabs.com/concepts/git-for-data) redirects to). Its SDK
reference describes this as managing branches, commits, tags and jobs over Apache Iceberg
lakehouses ([docs index](https://docs.bauplanlabs.com/llms.txt)). This is close to IceAge's
branch-per-PR builds. Bauplan's branches and commits cover the whole lake through its own catalog
and its own runtime; IceAge uses per-table Iceberg refs on an existing REST catalog and adds human
review, approvals and release channels.

### What is distinctive about IceAge

- **The table carries its own code.** Each snapshot IceAge writes has its signed transformation
  bundle in a Puffin file and its pinned input snapshot ids in the snapshot summary. These are open
  Iceberg metadata, so any engine or tool that reads the table can see what produced a snapshot and
  re-run it.
- **LTS release lines on plain Iceberg.** A release channel combines Iceberg branches, tags and
  views with a consumer roster, heartbeats and a sunset policy, and refuses to retire a line that
  still has readers.
- **One server for the whole loop.** History, PR review, CI, scheduling and release management run
  in one binary against an existing Iceberg REST catalog.

IceAge is v0.1.0. The projects above have far more users, integrations and production hours, and
several of them do individual parts of this better today.
