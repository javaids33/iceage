# Where IceAge's work runs, and what needs LakeSail

This page answers one question: which parts of IceAge need a SQL engine, which need LakeSail in
particular, and which run inside the IceAge binary with no engine at all. It then checks five
statements about where the product is going against the code, and sketches an executor design.

Section 1 and 2 describe IceAge v0.1.1 as it is (main, commit `d526022`), with file and line
references. Section 3 onward is **design only**. Nothing in it is built. AWS is an idea: IceAge
has not been run on AWS.

## 1. What runs where today

IceAge talks to a Spark Connect server through one client, `SailClient`
(`crates/iceage-exec/src/sail.rs:248`). Every feature receives it as `Option<&SailClient>`; it is
set when a catalog has `sail_remote` (`crates/iceage-server/src/state.rs:312-316`). When it is
absent, `CatalogBridge` (`sail.rs:1130-1373`) does the same job through the Iceberg REST API and
IceAge's own Parquet and Avro code.

**Key:**
- **(a)** works with no Spark Connect server.
- **(b)** needs a Spark Connect server. Nothing in the request is Sail-specific, so Apache Spark
  3.5 or 4.x with the Iceberg runtime should do, **but only LakeSail 0.8.0 has been tested**.
- **(c)** needs LakeSail specifically.

| Feature | Class | Without Spark Connect | Evidence |
|---|---|---|---|
| Read history, branches, tags, Puffin code | (a) | Iceberg REST + object storage | `crates/iceage-storage/src/iceberg.rs` (REST client), `find_code` |
| Read table rows | (a) | IceAge reads manifest list → manifests → Parquet itself | `iceberg.rs:1374-1455` (`scan_table`) |
| Create / drop PR branch | (a) | REST `set-snapshot-ref` / `remove-snapshot-ref` | `sail.rs:1140-1147`, `1175-1182`; `iceberg.rs:751`, `860-875` |
| Write build output to a branch | (a) | IceAge writes Parquet, manifest, manifest list, commits through REST | `iceberg.rs:1457-1618` (`write_arrow_snapshot`); `sail.rs:1247-1256` |
| Attach signed code (Puffin) | (a) | Always IceAge, even with Sail | `crates/iceage-exec/src/runner.rs:319-327` |
| Merge (fast-forward `main`) | (a) | REST commit with `assert-ref-snapshot-id` | `iceberg.rs:822-858`; `sail.rs:1167-1171` |
| Revert / rollback | (a) | REST | `sail.rs:1184-1192`; `crates/iceage-cicd/src/pr.rs:1235`, `1323` |
| Row diff (`EXCEPT ALL` semantics) | (a) | Arrow multiset diff in memory | `sail.rs:1028-1128` (`arrow_diff_rows`), `1361-1371` |
| Gates `min_rows`, `not_null`, `unique`, `max_null_percent` | (a) | Evaluated on Arrow batches | `sail.rs:896-1026` (`check_gates_arrow`), `1281-1287` |
| `max_change` post-merge rule | (a) | Arrow column sum | `crates/iceage-cicd/src/hooks.rs:671-711` |
| `wasm` bundles (Rust → WASI) | (a) | Wasmtime in process; inputs read by IceAge | `runner.rs:223-247`; `crates/iceage-exec/src/wasm_sandbox.rs:97-101`, `166`, `237-245` |
| `exec` bundles (Python, Node, Bash) | (a) | `docker run` or host subprocess; inputs read by IceAge | `runner.rs:248-272`; `crates/iceage-exec/src/polyglot.rs:154-258` |
| Reproduce a `wasm` / `exec` snapshot | (a) | | `runner.rs:535-552` |
| Scheduler, integrations, downstream triggers | (a) | Writes go through the same bridge | `crates/iceage-cicd/src/scheduler.rs`; `crates/iceage-ops/src/integrations.rs:455-498`, `504-683` |
| LTS backport (`branch` mode) | (a) | `scan_table` + bridge write | `crates/iceage-cicd/src/channels.rs:797-812` |
| LTS / migration compatibility views | (a) if the catalog supports REST views | Sail is tried first, REST `create_view` otherwise | `channels.rs:1083-1120`; `crates/iceage-cicd/src/migrations.rs:125-162` |
| `sql` bundles: build | **(b)** | Refused: `SAIL_NOT_CONFIGURED` | `runner.rs:163-165`, `211-222` |
| `sql` bundles: reproduce | **(b)** | Refused | `runner.rs:512-520` |
| `sql_assert` gate | **(b)** | Refused in builds; silently skipped in health scoring | `sail.rs:1012-1014`; `crates/iceage-ops/src/health.rs:669-674` |
| SQL hooks | **(b)** | Refused | `hooks.rs:440-457` |
| SQL preview tab (`POST …/tables/{fqn}/sql`) | **(b)** | 422 `SAIL_NOT_CONFIGURED` | `crates/iceage-server/src/routes.rs:1789-1817`; test `crates/iceage-server/src/lib.rs:713-724` |
| `sail_jobs_count` (`system.execution.jobs`) | **(c)** | Used only by a live smoke test | `sail.rs:452-456`, `2182` |

Notes on class (b):

- Branch operations on the Spark path use `CALL lake.system.fast_forward` and
  `lake.system.rollback_to_snapshot` (`sail.rs:550`, `572`). These are Iceberg's Spark procedures,
  but the catalog name `lake` is hard-coded; the quickstart sets it for Sail
  (`docker-compose.quickstart.yml:190-191`). On Apache Spark you would name the Iceberg catalog
  `lake` and enable the Iceberg SQL extensions.
- The protobuf is vendored from Spark Connect 4.1.4 (`sail.rs:28-30`). The client sends no auth
  token, drops `sc://` URI parameters such as `;token=`, and uses an IceAge-only `sc+tls://` scheme
  (`sail.rs:733-757`). So a hosted Spark Connect endpoint that needs a token cannot be used as it is.
- `rewrite_table_path`, which Sail 0.8.0 does not implement, is **not** used by IceAge. It matters
  only for the parent repository's second-site proof (`CHANGELOG.md:156`).
- The only measured Sail-specific failure is on Sail's side: Sail 0.8.0 could not write
  `<table>.branch_<pr>` on Cloudflare Basin because it does not fall back on Basin's 404 error type
  (`docs/ADOPTING.md:266`, `270-279`). The same PRs without Sail passed (`ADOPTING.md:260-264`).

### Two things the Spark path does worse than the native path

1. **Merge is check-then-act with Sail.** Without Sail, the merge commit carries
   `assert-ref-snapshot-id`, so the catalog refuses it if `main` moved (`iceberg.rs:838-844`). With
   Sail, IceAge loads the table, compares, then calls the procedure (`sail.rs:1155-1166`). A
   writer that lands between those two steps is overwritten. Branch operations never needed Spark;
   routing them through REST even when `sail_remote` is set removes this race. **Fixed after
   0.1.1:** `fast_forward_branch` now always merges through the REST commit with the assertion.
2. **Branch creation fails on some catalogs.** See the Basin note above.

### Limits of the native (no-engine) path

These are why "IceAge does not need an engine" is true for review and small transforms, not for
large tables:

- **Whole snapshots in memory.** `scan_table` reads every data file of the snapshot into Arrow,
  with no column projection, no predicate or partition pruning (`iceberg.rs:1403-1452`). Transform
  memory is capped at 512 MiB and output at 64 MiB (`wasm_sandbox.rs`, `MEMORY_LIMIT_BYTES`,
  `MAX_STDOUT_BYTES`; `polyglot.rs:24-25`, `288`). `exec` scripts time out after 30 s by default
  (`polyglot.rs:24`).
- **Delete files are ignored.** Manifest entries whose `content` is not 0 are skipped
  (`iceberg.rs:1694-1700`). On a merge-on-read table with position or equality deletes, IceAge
  will read rows that were deleted. It should refuse such tables until it applies deletes.
- **Unpartitioned writes only.** The manifest IceAge writes declares an empty partition spec with
  id 0 (`iceberg.rs:1813`, `1833-1836`), and each output is one Parquet file in an overwrite
  snapshot.
- **Append rewrites the table.** A native `append` integration reads the whole table, adds the new
  rows and writes it all back (`integrations.rs:480-496`).
- **Branch writes carry no requirement.** `write_arrow_snapshot` commits with
  `requirements: vec![]` (`iceberg.rs:1598`). Branches are per PR or per run, so this rarely
  matters, but two writers on one branch would not be detected.
- Columns are matched to Parquet by name. Iceberg resolves by field id; renamed columns were not
  tested.

### How transforms get their inputs and return output

IceAge is the only component that touches the catalog or storage. For `wasm` and `exec` bundles it
pins the input snapshots, reads them with `scan_table`, and hands the rows to the code:

- `wasm`: input files in a read-only `/in` preopen, output as an Arrow IPC stream on stdout, no
  network (`wasm_sandbox.rs:97-101`, `159-167`, `237-245`).
- `exec`: input files in `/in` as Arrow, JSONL or TSV; output on stdout; in container mode
  `--network=none --read-only --cap-drop=ALL --memory=512m` (`polyglot.rs:280-307`). The runtime is
  one of `python`, `node`, `bash` (`polyglot.rs:166-173`).

IceAge then validates the output, writes it to the branch and runs the gates. The script never sees
catalog or storage credentials, and does not use PyIceberg. This is a strong property to keep in any
remote executor.

There is no bundle kind for a native binary. Rust runs as Rust compiled to WASI.

## 2. The five statements, checked

| # | Statement | Verdict | Why |
|---|---|---|---|
| 1 | "We don't need LakeSail." It is a test and showcase engine, not an investment. | **TRUE for the core loop; PARTLY overall** | PRs, row diffs, built-in gates, merge, revert, Puffin code, `wasm`/`exec` builds, schedules and backports run with no Spark Connect, and that was measured on Basin + R2 with Python `exec` bundles from git (`ADOPTING.md:260-264`, `docs/results/basin-live.md:82-95`). Needing an engine: `sql` bundles, `sql_assert`, SQL hooks, SQL preview. Those need *a* Spark Connect server, not Sail; nothing but a test is Sail-only. The code still carries the brand: `SailClient`, `sail_remote`, API code `SAIL_NOT_CONFIGURED`, `query_engine` default `'sail'` (`crates/iceage-storage/src/db.rs:812`). The docs and site present LakeSail as a core box. |
| 2 | IceAge reads Iceberg itself and runs the Rust binary or transforms without LakeSail. | **PARTLY** | Reads and writes Iceberg itself: yes (`scan_table`, `write_arrow_snapshot`), with the limits in section 1 (memory, deletes ignored, unpartitioned writes). Transforms: `wasm` and `exec` yes; `sql` no. "Rust binary": only as Rust compiled to WASI; there is no native-binary kind. |
| 3 | IceAge can be its own scheduler, like Airflow: pull the code and run it. | **PARTLY** | Has: cron (`crates/iceage-core/src/cron.rs:248`, `509`), input-change triggers (`scheduler.rs:147-196`), a leader lease (`crates/iceage-server/src/background.rs:32-61`), write-audit-publish per run (`sched_*` branch → gates → fast-forward → post-merge hooks with auto-rollback, `scheduler.rs:211-420`), skip-if-unchanged, downstream rebuilds after an integration load (`integrations.rs:504-683`), event-triggered YAML workflows (`crates/iceage-cicd/src/workflows.rs:15-48`, `420-701`). The scheduled code comes from the signed bundle attached to the table, **not from git**; git is fetched only when someone opens a PR or runs `iceage run --from-git` (`crates/iceage-exec/src/git_repo.rs:190-215`). Missing: see section 2.1. |
| 4 | IceAge can launch the compute a job needs (Kubernetes pod, Lambda, ECS, EC2) with correct IAM. | **NOT YET** | Execution is in-process Wasmtime, a local `docker` CLI call, or a host subprocess (`polyglot.rs:97-104`, `220-245`, `280-307`). There is no executor abstraction to add a backend behind. The published image does not include the `docker` CLI (`Dockerfile:38-46`), so mounting the socket alone does not enable the container sandbox. IAM: S3 routes accept static keys, an STS session token or the EC2 instance profile; `assume_role_arn` is refused and the builder does not read the environment, so IRSA, EKS Pod Identity, ECS task roles and Lambda's role credentials are not picked up (`crates/iceage-storage/src/routes.rs:344-385`). Catalog auth is none, bearer or OAuth2 client credentials; no SigV4 (`iceberg.rs:375-390`), which AWS Glue's and S3 Tables' Iceberg REST endpoints use. |
| 5 | End goal: the IceAge executable runs in AWS Lambda, EC2, etc. | **EC2: likely today, untested. Lambda: NOT YET** | EC2 is the on-prem shape on a VM: one instance, `state.db` on EBS, instance profile for S3. Not run on AWS (`docs/ROADMAP.md:204-205`). Lambda blockers: state in local SQLite (Postgres is only probed, `crates/iceage-storage/src/postgres.rs:28-108`), scheduler as an in-process loop with no run-once tick (`background.rs:63-87`; the API has only `scheduler/status`, `pause`, `resume`), `git` and `docker` invoked as host binaries (`git_repo.rs:163`), the credential chain above, and whole-snapshot reads inside Lambda's memory and 15-minute limits. |

### 2.1 Scheduler: what is missing compared with Airflow

- **Git as the trigger.** No polling of a repository and no push webhook. A commit does not open a
  PR by itself.
- **Explicit dependencies.** Dependencies are implicit: a downstream table rebuilds when its pinned
  input snapshot changes. Within one tick, due bundles run in catalog listing order, not in
  dependency order, so a chain can take one tick per level.
- **Retries.** A failed run drops its branch, raises an alert and is tried again on every later
  tick while it is still due (`scheduler.rs:275-297`). There is no retry count, no backoff, and the
  alert repeats each tick.
- **Backfills / catch-up.** None. A cron schedule fires once when due; missed intervals are not
  replayed.
- **Concurrency.** Runs execute one at a time in the server process. There are no pools or limits.
- **Run history.** Workflow runs have records and a UI (`/api/workflow-runs`). Scheduled runs leave
  log lines, alerts and a key-value marker, but no run table or page.
- **High availability.** The lease lives in SQLite (`crates/iceage-storage/src/db.rs:2493`), so only
  one instance is safe.

### 2.2 Corrections to `docs/DEPLOYMENT.md`

Checked against the code. Do not edit that file from here; these are for the owner.

1. "Builds will still need a container that starts on demand, because Spark-style SQL does not fit
   in a function." True only for `sql` bundles. `wasm` builds already run in process, and `exec`
   builds need only a Python or Node runtime.
2. "The catalog's ref assertion already makes merges safe." Was true only when `sail_remote` was
   unset; fixed after 0.1.1, and DEPLOYMENT.md now says so.
   With Sail the merge is check-then-act (`sail.rs:1155-1166`). There is also no per-table lock in
   the server; "merge serialized by one process" means requests happen to share one process, not
   that merges are queued.
3. The on-prem diagram and table have no IceAge → object storage connection, and say LakeSail
   writes the data. IceAge always reads and writes data files, manifests and the Puffin code file
   itself (`ADOPTING.md:196-199`; `runner.rs:319-327`), and writes everything when Sail is absent.
4. The serverless blockers table is missing: the `git` and `docker` host binaries, the AWS
   credential chain (no IRSA, task role or Lambda role credentials), and SigV4 catalog auth.
5. Correct as written: `iceage-core` converts cron to EventBridge syntax (`cron.rs:57-68`, `289`,
   `338`); `VaultTransitSigner` exists (`crates/iceage-core/src/keyring.rs:588`).

## 3. Design sketch: an `Executor` backend (not built)

**Goal.** Let a bundle run on local Wasmtime, a local container, a Kubernetes Job, an ECS/Fargate
task or a Lambda function, while IceAge keeps the one thing that makes it safe: **only IceAge
commits to the catalog**.

### 3.1 The seam

Today the choice is a `match manifest.kind` in `runner.rs:211-278`. Each arm turns
`(code, input batches)` into output batches. That is the interface to extract:

```rust
// Design only.
pub struct JobSpec {
    pub run_id: String,                 // also the staging prefix
    pub bundle_sha256: String,          // the job verifies the code it fetched against this
    pub bundle_uri: String,             // s3://…/_iceage/bundles/<sha256>.tar, or inline for local
    pub kind: BundleKind,               // Wasm | Exec { runtime } | Sql
    pub entrypoint: String,
    pub protocol: Protocol,             // arrow | jsonl | tsv
    pub inputs: Vec<InputRef>,          // alias -> staged file URI (mode A) or table+snapshot (mode B)
    pub output_uri: String,             // s3://…/_iceage/runs/<run_id>/out/
    pub limits: Limits,                 // cpu, memory, timeout, output bytes
    pub identity: Option<String>,       // a name an admin mapped to a role; never an ARN from the bundle
}

#[async_trait]
pub trait Executor: Send + Sync {
    fn name(&self) -> &'static str;     // "local", "container", "k8s", "ecs", "lambda"
    fn supports(&self, spec: &JobSpec) -> bool;
    async fn submit(&self, spec: &JobSpec) -> Result<JobHandle>;
    async fn wait(&self, h: &JobHandle, deadline: Instant) -> Result<JobStatus>;
    async fn logs(&self, h: &JobHandle, tail_bytes: usize) -> Result<String>; // redacted by IceAge
    async fn cancel(&self, h: &JobHandle) -> Result<()>;
}
```

The runner stays in charge of pinning inputs, reading output, validation, the branch write, gates
and Puffin. The executor only runs code.

### 3.2 Two data modes

- **Mode A, IceAge-mediated (default; today's contract).** IceAge reads the pinned inputs and
  stages them as Arrow files under `_iceage/runs/<run_id>/in/`. The job reads them, writes Arrow to
  `out/`, and exits. IceAge validates and commits. The job needs access to its run prefix only, and
  presigned URLs can remove even that. Limited by how much IceAge can read and stage.
- **Mode B, engine-direct (for large tables).** The job reads Iceberg itself (Spark, DataFusion,
  iceberg-rust) with a read-only role, writes Parquet files under a run prefix, and returns the list
  of files with their row counts. IceAge builds the manifest and commits. Iceberg REST cannot scope a
  write credential to one branch, so keeping the commit in IceAge is what keeps `main` protected.

### 3.3 Backends

| Backend | Image | Code delivery | Identity | Logs | Timeout | Result |
|---|---|---|---|---|---|---|
| **Local** (today) | none (Wasmtime) or host runtime | in memory | IceAge's own process; job has no credentials | captured stderr | fuel / `timeout_secs` | stdout |
| **Container** (today) | `python:3.12-slim` etc. by tag; should be pinned by digest | bind mount `/code` | none (`--network=none`) | stderr | `timeout_secs` | stdout |
| **Kubernetes Job** | per-runtime image pinned by digest | init container fetches the bundle by sha256 from object storage and checks the hash; or a git commit, which IceAge has already packaged and signed | a ServiceAccount per job class, bound to an IAM role with IRSA or EKS Pod Identity; IceAge's own ServiceAccount may only create, watch and delete Jobs in one namespace | pod logs API | `activeDeadlineSeconds`, `ttlSecondsAfterFinished` | `out/` prefix + exit code |
| **ECS / Fargate** | task definition per runtime | same fetch-by-digest shim | `taskRoleArn` per job class; IceAge needs `ecs:RunTask`, `ecs:DescribeTasks`, `ecs:StopTask` and `iam:PassRole` limited to those roles | CloudWatch via `awslogs` | none built in: IceAge calls `StopTask` | `out/` prefix + exit code |
| **Lambda** | container-image function per runtime | fetched by digest at invoke | the execution role belongs to the function, not the call, so one function per job class | CloudWatch | 15 min maximum | response payload is limited to 6 MB, so results go to `out/` |
| **Spark Connect** (today, for `sql`) | the engine's | SQL text | the engine's own | engine | gRPC deadline | Arrow batches |

EC2 is a host, not a backend: IceAge on EC2 uses Local or Container.

### 3.4 IAM: keep IceAge's identity and the job's apart

- **IceAge (control plane):** catalog read and ref commits; read and write on the warehouse; write
  on `_iceage/runs/*`; permission to start jobs (Kubernetes RBAC, or `ecs:RunTask` and `iam:PassRole`
  on job roles only, or `lambda:InvokeFunction` on job functions only). It never passes its own role.
- **Job, default:** read `runs/<run_id>/in/*`, write `runs/<run_id>/out/*`, nothing else. With
  presigned URLs, no role at all. No catalog access.
- **Job, named identity:** a bundle may ask for `identity: "orders-source-reader"`. An admin maps
  that name to a role in IceAge's settings. Adding or widening an identity in a PR is treated like
  loosening a gate: it needs an approval from someone other than the author.
- **Secrets:** resolved by the platform (Kubernetes Secret, Secrets Manager reference in the task
  definition), never placed in the job payload or IceAge's database.
- **Network:** default-deny egress except the object store endpoint (NetworkPolicy, security group,
  VPC endpoint).
- Prerequisite for all of it: S3 routes must accept the standard AWS credential chain
  (`AmazonS3Builder::from_env`), and the REST client needs SigV4 for AWS catalogs.

## 4. Recommended order

1. **Fix the wording** in the README, site and `DEPLOYMENT.md` (see the report that came with this
   page). No code.
2. **Make the no-engine path the safe default.** Route branch create, fast-forward and rollback
   through REST even when `sail_remote` is set (fixes the Basin branch failure; fast-forward is
   already done, which fixed the merge race).
   Refuse tables with delete files or a non-empty partition spec in the native path until they are
   supported. Add an assertion to native branch writes.
3. **Embedded SQL.** Run `sql` bundles, `sql_assert`, SQL hooks and the SQL preview on an embedded
   engine (Apache DataFusion is the natural choice in Rust; Sail is itself built on it, per Sail's
   documentation, not checked here). Keep Spark Connect as an optional remote SQL backend. Note the
   dialect difference: bundles are written in Spark SQL today. After this step statement 1 is fully
   true.
4. **AWS credentials.** Standard credential chain for S3 routes, SigV4 for the REST catalog. Needed
   for any AWS deployment beyond static keys or an instance profile.
5. **Executor trait.** Move Local and Container behind it with no change in behaviour, then add a
   Kubernetes Job backend (it also serves on-prem), then ECS/Fargate, then Lambda.
6. **Scheduler.** A run-once tick (CLI command and endpoint), a scheduled-run table and page,
   retry count with backoff, a concurrency limit, dependency order within a tick, and git
   polling or a push webhook that **opens a PR** (not one that merges).
7. **Pluggable state store** (Postgres). Needed for HA and for running the control plane serverless.

## 5. Measured versus idea

**Measured (with where):**
- No-Sail PRs, row diff, merge, revert and Puffin read-back on Cloudflare Basin + R2, with Python
  `exec` bundles opened from a git repository (`ADOPTING.md:260-264`,
  `docs/results/basin-live.md:82-95`).
- Sail 0.8.0 branch write on an existing table failing on Basin (`ADOPTING.md:266`).
- SQL builds and diffs through LakeSail 0.8.0 on the quickstart's `site-a`, and the non-Sail path on
  `site-b` (`docs/ARCHITECTURE.md:206`).
- Unit and integration tests that run PR, merge, scheduler and workflow flows with `sail: None`
  (for example `pr.rs:1611`, `scheduler.rs:558`, `workflows.rs:884`). They were not re-run for this
  page.

**Read from the code, not run:**
- Every class (a)/(b)/(c) above, the merge race on the Sail path, delete files being ignored,
  unpartitioned writes, the credential chain gaps, and the missing `docker` CLI in the image.
- That Apache Spark Connect would work in place of Sail. Plausible from the request shapes; untested.

**Idea only:**
- Everything in sections 3 and 4. Any AWS deployment: EC2, ECS, EKS, Lambda.
