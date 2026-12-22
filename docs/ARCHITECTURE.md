# IceAge Architecture & Enterprise Readiness

IceAge (`iceage`) is code-aware change control for Apache Iceberg™ tables. It packages **branch, check and review for Iceberg changes**, **tables that carry their code** (signed code bundles carried in Puffin sidecars), **multi-branch release channels**, **polyglot execution**, **data integrations**, and **asset health observability** into a single statically linked Rust binary with an embedded React/TypeScript Web UI.

---

## 1. System Topology & Crate DAG

The workspace is structured as an acyclic dependency graph of seven Rust crates (plus `iceage-playground`, a separate WebAssembly build of the review rules for the browser playground, not used by the server) and an embedded Vite/React/TypeScript frontend (`web/dist`, compiled into the binary via `rust-embed`).

```mermaid
flowchart TD
    cli["iceage-cli (CLI & subcommands)"] --> server["iceage-server (Axum :18095 + React SPA)"]
    cli --> cicd["iceage-cicd (Workflows, Guardrails, Hooks, PRs, Alerts)"]
    cli --> ops["iceage-ops (Connectors, Asset Health, Plugin Registry)"]
    server --> cicd
    server --> ops
    cicd --> exec["iceage-exec (LakeSail gRPC, Wasmtime WASI, Polyglot, Git)"]
    ops --> exec
    exec --> storage["iceage-storage (object_store, Iceberg REST, Avro/Parquet, State DB)"]
    storage --> core["iceage-core (Puffin v1, USTAR Bundles, Ed25519 Keyring, Security)"]

    storage --> s3["Object Storage (S3 / ADLS Gen2 / GCS / MinIO)"]
    storage --> rest["Iceberg REST Catalogs (tested: apache/iceberg-rest-fixture site-a / site-b, Cloudflare Basin Catalog)"]
    exec --> sail["LakeSail Spark Connect (gRPC :50051)"]
    exec --> wasi["Wasmtime WASI Sandbox (no network, fuel + memory caps)"]
    exec --> docker["Container Polyglot Runner (Python / Node / Bash)"]
    ops --> plugins["Plugins (cli_jsonrpc / wasi / http, e.g. dbt-iceage)"]
```

### Crate Responsibilities

| Crate | Scope |
| --- | --- |
| `iceage-core` | Puffin v1 reader/writer (`PFA1`, `64 MiB` zstd bomb cap, `1024` blob cap), deterministic USTAR tar bundler, `manifest.json` schema, Ed25519 keyring lifecycle (`ACTIVE`, `HISTORICAL_VERIFY_ONLY`, `REVOKED`), cron/EventBridge parser, SQL/path injection guards, `PluginExecutor` trait. |
| `iceage-storage` | Longest-prefix `object_store` router (`s3://`, `abfss://`, `az://`, `gs://`, `file://`), Iceberg REST catalog & view client, Avro/Parquet snapshot & manifest reader, Git-style snapshot DAG reconstruction, cross-bucket lineage graph, control-plane state persistence. |
| `iceage-exec` | LakeSail Spark Connect gRPC client + direct Iceberg REST / Arrow-Parquet fallback (for non-Sail catalogs such as `site-b`), Wasmtime WASI executor, container-isolated & `dev_fallback` polyglot runners, Git repository sync/diff/`--from-git` packager. |
| `iceage-cicd` | Declarative YAML workflow engine, branch-protection guardrails, lifecycle hooks (`pre-build`, `pre-merge`, `post-merge`, `pre-rollback`, `post-rollback`), alert inbox + HMAC-SHA256 webhooks, single/multi-table data PRs (with control rebuilds for fair row diffs), candidate PRs (one per variant, compared by a reviewer), scheduler, LTS release channels, 1-commit rollback, `v1`/`v2` migrations. |
| `iceage-ops` | Built-in ingestion connectors (`object_store`, PostgreSQL, MySQL, HTTP API) with downstream DAG triggering, 0–100 Asset Health scorer (freshness, quality, contract, maintenance), plugin discovery & execution (`cli_jsonrpc`, `wasi`, `http`). |
| `iceage-server` | Axum HTTP API (`:18095`), `rust-embed` SPA fallback, `/api/healthz` readiness probe, background scheduler/health loop. |
| `iceage-cli` | Ergonomic operator CLI (`--catalog`, `--json`, `--state-db`, `--api-url`) targeting either a local state store or a remote `iceage serve` daemon. |

---

## 2. Tables That Carry Their Code & Interop Invariants

Every IceAge table release bundles its transformation code (`sql`, `wasm`, or `exec`), `manifest.json` (inputs, gates, `after` post-merge rules, optional cron schedule, Git provenance), and Ed25519 signature into a **deterministic USTAR tar** compressed with zstd and stored as a **`rustlake-table-code-v1`** blob (a legacy wire name, kept for compatibility) inside an Apache Iceberg **Puffin v1** statistics file alongside the snapshot.

### Critical Interoperability Invariant

- **PyIceberg `0.12` compatibility:** IceAge intentionally does **not** list the `rustlake-table-code-v1` blob entry inside `statistics[].blob-metadata` in Iceberg `metadata.json`; the Puffin file itself carries the signed blob and IceAge cross-checks snapshot summary properties (`table-code.sha256`, `table-code.version`, `table-code.signer`) against the Puffin payload before unpacking. Listing custom blob types in `metadata.json` breaks stock PyIceberg `0.12` table loading (fixed upstream in merged `apache/iceberg-python#4936`; `lakehq/sail#3374` is merged and `apache/iceberg#19609` is in review).
- **Catalog / namespace naming:** When running with LakeSail (`SAIL_CATALOG__DEFAULT_CATALOG=lake`), never create a namespace literally named `lake`, which causes Sail `0.8.0` to report an empty namespace.
- **Sail execution telemetry:** LakeSail populates `system.execution` job/stage/task tables only when launched with `SAIL_MODE=local-cluster`.

---

## 3. Multi-Branch Git Model and Release Channels

IceAge maps Git collaboration semantics directly onto Apache Iceberg snapshot references (`branches` and `tags`), avoiding full table copies while isolating schema and logic changes until verified.

```mermaid
flowchart LR
    s0["s0: Initial Signed Baseline"] --> s1["s1: Production Snapshot"]
    s1 --> main["main (v2-current)"]
    s1 --> lts["lts_v1 (v1-lts)"]
    s1 --> feat["feat_v2_enrichment (PR branch)"]
    s1 --> hotfix["hotfix_bad_nulls (checks failing)"]

    lts --> lts2["s2_lts: v1 Patch Release"]
    feat --> feat2["s3_feat: v2 Enriched Schema (PR Open)"]
    hotfix --> bad2["s4_bad: Null Regression (Gate Rejected)"]
```

### How a change moves (v0.1.0, measured on the quickstart stack)

- **Schema per snapshot.** Iceberg has one current schema per table, and every snapshot records
  the schema it was written with. When IceAge writes a PR branch with new columns, it adds the
  schema, writes the branch, then sets the table's current schema back to `main`'s snapshot schema.
  Merging (fast-forward) and reverting set the current schema to the target snapshot's schema in
  the same commit. Schema diffs compare snapshot schemas, so a hotfix PR built while a wider feature
  branch exists shows no schema change.
- **Fair row diffs.** Each build writes the input snapshot ids it read (`table-code.inputs`) into
  the snapshot summary. When a PR's inputs differ from the ones `main` was built from, IceAge re-runs
  `main`'s code on the PR's input snapshots into a temporary `ctl_*` branch, diffs the PR branch
  against that control, then drops it. The PR records which mode was used (`main_snapshot`,
  `control_rebuild`, `new_table`). A PR that adds a column counts every row where that column is
  non-null as changed.
- **Out of date.** A PR records the `main` snapshot it was built on. If `main` moves, the PR shows
  *Out of date* and merge is refused with the two snapshot ids. *Update branch* (API, CLI, UI, and
  every *Recheck*) rebuilds the branch on the new `main` and keeps approvals.
- **Workflows block the merge.** A PR merges only when the latest run of each `pull_request`
  workflow passed. A failed run refuses the merge (the same result that shows the PR as
  *Checks failing*); a run that has not finished refuses it with "workflows still running". A PR
  with no `pull_request` workflows is not affected. There is no override.
- **Weakened checks.** Removing or loosening a quality gate, an `after` rule or a schema contract
  is a guardrail violation until someone other than the author approves.
- **Scheduled runs that change nothing commit nothing.** If a scheduled build reproduces `main`
  (same columns, zero-row `EXCEPT ALL` diff), its branch is dropped and the check is recorded, so
  open PRs stay mergeable.
- **Tags are immutable through IceAge.** Re-tagging the same snapshot is a no-op; moving a tag is
  refused. Other catalog clients with write access can still move or drop a tag.

### Release Channels

- **Release Channels** bind a tier (`CURRENT`, `LTS`, `CANARY`, `RETIRED`) to an Iceberg ref or a
  compatibility view. `CANARY` is a label you set by hand; IceAge does not split traffic between
  versions.
- **LTS backports.** A `compat_view` LTS channel is a view over the latest data limited to the v1
  columns ("Refresh LTS view"). An `iceberg_branch` LTS channel gets a new snapshot on its ref holding
  the source rows projected to the v1 columns; the ref never moves onto a v2 snapshot. Note that
  engines reading a branch *by name* use the table's current schema, so v2 columns appear as NULL;
  reading the LTS snapshot by id, or using a `compat_view` channel, gives exactly the v1 columns.
- **Readers are registered, not discovered.** A channel's consumers are added by hand, by heartbeat,
  or by a query that names itself with `X-IceAge-Consumer`. Ad-hoc queries in the SQL preview are
  not recorded. Sunset policies warn or refuse new registrations; they do not block reads at the
  query engine.
- **Dual-Version Migrations (`iceage-cicd::migrations`)** maintain a `v1` compatibility view or dual-write table alongside `v2` while recording `v1_reads_estimate` and a `sunset_at` deadline.
- **Blast-Radius Lineage (`iceage-storage::lineage`)** resolves manifest `inputs` and downstream views across catalogs and buckets so reviewers see every affected consumer before approving a schema change.

---

## 4. GitOps Full-Deployment Export & Import

To support auditable change control, disaster recovery, and promotion across `dev` -> `staging` -> `prod`, IceAge serializes its control-plane state as deterministic YAML/JSON manifests committed to a target Git branch:

1. **Export (`gitops export`)** writes catalogs, `storage_routes`, guardrails, lifecycle hooks, workflows, release channels, migrations, integrations, and public keyring metadata into a Git branch.
2. **Secret Redaction Boundary:** Credentials (`secret_access_key`, `client_secret`, GCP SA JSON, webhook secrets) and local Ed25519 private keys are never serialized into Git; routes emit `${ENV_VAR}` references or cloud workload-identity configs (`iam_sts`, `managed_identity`, `workload_identity`).
3. **Import (`gitops import`)** validates schema and identifiers, supports `--dry-run` diffs, and reconciles target control-plane tables idempotently without disturbing Iceberg table data or active snapshots.

---

## 5. Enterprise Security Model

### 5.1 Bundle Integrity & Ed25519 Keyring Lifecycle

1. Bundles are canonicalized into deterministic USTAR archives (sorted paths, normalized metadata), hashed with SHA-256, and signed with Ed25519.
2. Keys progress strictly through `ACTIVE` -> `HISTORICAL_VERIFY_ONLY` (rotation: historical snapshots still verify, new writes rejected) -> `REVOKED` (all writes and verifications fail immediately).
3. Signature verification, SHA-256 integrity checks, and anti-downgrade property cross-checks execute **before** decompressing or unpacking any tar entry.
4. Decompression and extraction enforce a `64 MiB` zstd output cap, `1024` Puffin blob cap, and strict rejection of `..` traversal, absolute paths, symlinks, and hardlinks.

### 5.2 External KMS / Vault Signing

For regulated enterprises where signing keys must never touch container disks, IceAge separates signing behind a signer abstraction:
- **Local Ed25519 Keyring (built-in, proven):** Private keys stored in `$ICEAGE_DATA_DIR/.iceage/keys/<key_id>.key` (`0600`) or injected transiently via `ICEAGE_SIGNING_KEY`.
- **HashiCorp Vault Transit (implemented, not yet run against a live Vault):** a key with provider `hashicorp_vault` signs through Vault's `/v1/{mount}/sign/{key}` endpoint, using `VAULT_ADDR`, `VAULT_TOKEN` and `VAULT_NAMESPACE`. The token is never written to the database.
- **AWS KMS / GCP Cloud KMS (not implemented):** the provider names `aws_kms` and `gcp_kms` are reserved in the keyring, but no signer exists for them yet.

### 5.3 Role-Based Access Control (RBAC) & Auditability

Every state-changing route of the REST API (also used by the CLI with `--api-url`) has a minimum
role in one table, `ROUTE_POLICIES` in `crates/iceage-server/src/guard.rs`, enforced by one
middleware that refuses unlisted routes. Refusals and changes are written to the audit log.
[SECURITY.md](SECURITY.md) lists every route with its role and who audits it.
- **`viewer`**: Read-only access to catalogs, commit DAGs, diffs, lineage, asset health, and alerts; read-only SQL preview.
- **`engineer`**: Open and update data PRs (including from a git repo), close or reject their own (Approver and Admin may close any), trigger workflows, run integrations, create release channels, ack alerts, export redacted GitOps snapshots.
- **`approver`**: Approve/merge data PRs, revert tables, toggle holds, drop branches, promote/retire channels, retire migrations.
- **`admin`**: Catalogs, storage routes, webhooks, plugins, workflow definitions, git repos, integrations, guardrails, lifecycle hooks, Ed25519 keyring trust/revocation, tokens, RBAC bindings, and GitOps imports.

The local CLI without `--api-url` writes the state database directly and is an admin/local-only
path; the HTTP API with `ICEAGE_AUTH_MODE=enforced` is the enforced boundary.

Identity comes from API tokens (`iceage_pat_…`) or, in the default `dev_header` mode, from
`X-IceAge-Actor`/`X-IceAge-Role` headers that anyone can set. There is no SSO/OIDC integration in
v0.1; use `ICEAGE_AUTH_MODE=enforced` with tokens for anything shared. In `dev_header` mode,
`iceage serve` refuses to start on a non-loopback bind address unless
`ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` is set, and then logs a warning at startup and at most every
five minutes while requests arrive.

Catalog and storage-route secrets are stored in plain text in the SQLite state database. The audit
log's SHA-256 chain is unkeyed and has no external anchor; export it and record the `head_hash`
outside IceAge if it has to serve as evidence.

Sensitive credential values are masked (`***`) in API responses and redacted from logs and webhook payloads. Outbound alert webhooks are authenticated with `X-IceAge-Signature-256` (HMAC-SHA256).

### 5.4 Execution Sandboxes

| Transform Kind | Isolation Mechanism | Network | Env Vars | Resource Limits |
| --- | --- | --- | --- | --- |
| **`sql`** | Executed via LakeSail Spark Connect (or direct Arrow/Parquet fallback) using validated identifiers | Catalog/S3 only | None injected from bundle | Configurable query timeout (`120s` default) |
| **`wasm`** | `wasmtime` WASI sandbox with read-only `/in` Arrow IPC directory | **None** | **Cleared** | Fuel cap (`5e9`) + `512 MiB` memory cap |
| **`exec` (container mode)** | `docker run --network=none --read-only --cap-drop=ALL --security-opt=no-new-privileges` | **None** | **Cleared** | `512 MiB` RAM, `64` PIDs, `30s` timeout |
| **`exec` (`dev_fallback`)** | Host subprocess with cleared host environment (explicitly flagged in logs & UI when Docker socket is unavailable) | Host | **Cleared** | `30s` timeout |

### 5.5 Post-Merge Rollback

When a `critical: true` `post-merge` hook or manifest `after` assertion fails after merging a single- or multi-table Data PR:
1. IceAge rolls back every target table in the PR to its recorded pre-merge snapshot. Each table is
   its own Iceberg commit, so a multi-table merge or rollback is not atomic: a reader can see one
   table rolled back before another.
2. IceAge sets `table-code.hold=true` on the affected table(s) so scheduled cron runs cannot overwrite the rollback.
3. IceAge records a critical alert in the inbox and delivers HMAC-signed webhook notifications.

---

## 6. High Availability (HA) & Leader Leases

IceAge supports two control-plane deployment topologies:

1. **Single-Node Embedded Mode (default):** Uses local SQLite in WAL mode (`.iceage/state.db`). Zero external database dependencies; ideal for local development, CI runners, and small dedicated deployments.
2. **Multi-Replica HA Mode (planned, not implemented):**
   - The target is several `iceage serve` replicas sharing one PostgreSQL 16+ database (`ICEAGE_DATABASE_URL`) behind a load balancer.
   - **Built today:** background loops (cron dispatch, integration triggers, health evaluation) take a time-bounded lease row (`scheduler_leases`) with a fencing token and heartbeat renewal. Only the lease holder fires scheduled runs.
   - **Not built yet:** that lease, and all other state, lives in the local SQLite file. `ICEAGE_DATABASE_URL` is only parsed and probed. Until `StateDb` has a Postgres implementation, run exactly one replica.

---

## 7. BYOC Deployment Across AWS, Azure & GCP — Honesty Matrix

IceAge routes storage URIs (`s3://`, `abfss://`, `gs://`) by longest prefix match through Rust `object_store` and is designed for Bring-Your-Own-Cloud (BYOC) deployment inside customer VPCs/VNets (Kubernetes, ECS/Fargate, Cloud Run, or VMs).

In keeping with strict engineering honesty, the table below separates what is **measured and proven today** from cloud integrations that are **implemented/configured as BYOC blueprints and awaiting real cloud soak tests**:

| Capability / Environment | Status | Evidence & Notes |
| --- | --- | --- |
| **MinIO S3 (`cgr.dev/chainguard/minio:latest`) + Dual Iceberg REST (`1.10.1`)** | **Proven** | Tested end-to-end across `site-a` (`s3://warehouse/`) and `site-b` (`s3://othersite/`), including standalone `docker-compose.quickstart.yml`. |
| **LakeSail `0.8.0` (`local-cluster`) + Direct Arrow/Parquet Parity** | **Proven** | Verified SQL builds, `EXCEPT ALL` diffs on `site-a`, and direct REST/Arrow parity without Sail on `site-b`. |
| **Signed Puffin Bundles, Ed25519 Keyring, WASI Sandbox & Polyglot Runners** | **Proven** | Verified by `cargo test --workspace`, PyIceberg `0.12` interop invariants, and `dbt-iceage` JSON-RPC test suite. |
| **Data PRs, Guardrails, Lifecycle Hooks, Post-Merge Rollback + Hold, Alerts** | **Proven** | Verified in unit/integration tests and live narrated walkthrough (`docs/demo/iceage-walkthrough.mp4`). |
| **Cloudflare Basin Catalog (Iceberg REST `/v1/config` handshake + prefix) with R2 storage** | **Proven** | Run live on 21 December 2026: read, PR, row diff, merge, revert and Puffin read-back with IceAge committing itself; Sail 0.8.0 branch writes to existing tables fail on Basin. See [ADOPTING.md](ADOPTING.md). |
| **Other engines reading IceAge tables** | **PyIceberg 0.12.0 and Spark Connect via LakeSail 0.8.0 only** | JVM Spark, Trino and other engines have not been tested with IceAge. |
| **PostgreSQL Control Plane (`--profile ha`) & Leader Leases** | **Not yet: Postgres is probed, state stays in SQLite** | `ICEAGE_DATABASE_URL` is parsed and a connection probe runs, and `--profile ha` starts `postgres:16-alpine`. All control-plane state, including `scheduler_leases`, is still stored in the local SQLite file, so multiple replicas cannot share it yet. The next step is a Postgres implementation of `StateDb`. |
| **AWS S3 / AWS S3 Tables (IAM STS `AssumeRole`, IRSA, KMS)** | **Configured — Awaiting Cloud Soak Test** | `object_store` AWS backend & config templates exist in `iceage.example.yaml`; **not yet soak-tested on live AWS S3 Tables**. See platform constraints below. |
| **Azure ADLS Gen2 / Blob (Managed Identity, Key Vault)** | **Configured — Awaiting Cloud Soak Test** | `object_store` Azure backend & `abfss://` route templates exist in `iceage.example.yaml`; **not yet soak-tested on live Azure**. |
| **GCP Cloud Storage (Workload Identity / ADC, Cloud KMS)** | **Configured — Awaiting Cloud Soak Test** | `object_store` GCS backend & `gs://` route templates exist in `iceage.example.yaml`; **not yet soak-tested on live GCP**. |
| **AWS EventBridge / Lambda Serverless Trigger Runtime** | **Design Proposal Only** | Manifest `schedule` syntax maps cleanly to EventBridge `cron(...)`, but no AWS Lambda/EventBridge infrastructure code is deployed or tested yet. |

### Known Cloud Platform Constraints (AWS S3 Tables)

Operators planning an AWS S3 Tables evaluation should account for two platform behaviors documented during upstream investigation:
1. **Branch retention blocks snapshot expiration:** On AWS S3 Tables, any user-defined branch prevents automatic snapshot clean-up for that table. Always drop ephemeral PR/trial branches after merge or close (which IceAge automates on PR close/merge).
2. **No IAM branch condition key:** AWS IAM for S3 Tables does not currently expose a branch-level condition key to stop a principal with branch-write permissions from advancing `main`. Enforce branch protection through IceAge guardrails and dedicated catalog credentials until catalog-side branch ACLs are available.
