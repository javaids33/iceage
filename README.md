<p align="center">
  <img src="assets/iceage-logo.svg" alt="IceAge: code-aware change control for Apache Iceberg™" width="320" />
</p>

# IceAge (`iceage`)

**Code-aware change control for Apache Iceberg™ tables: every change goes on a branch and through checks before it reaches main, is tied to the code and input snapshots that built it, and undone together with that code. One Rust binary with a web UI.**

Try it in your browser: [playground](https://iceage-git.pages.dev/play/) (a model of IceAge's rules, nothing to install) · [guided tours](https://iceage-git.pages.dev/demo/) (recorded from a real run) · [quickstart](docs/QUICKSTART.md)

## Why IceAge exists

IceAge is open-source change control for Apache Iceberg™ tables that knows about code: each change runs on its own Iceberg branch, passes its checks (and, if you require it, someone else's approval) before it reaches main, and records the signed code and input snapshots that produced it, so it can be reproduced or undone together with that code.

It is an independent project. It is not part of, or endorsed by, the Apache Software Foundation or the Apache Iceberg project. Fixes found along the way go upstream: [apache/iceberg-python#4936](https://github.com/apache/iceberg-python/pull/4936) and [lakehq/sail#3374](https://github.com/lakehq/sail/pull/3374) are merged, and [apache/iceberg#19609](https://github.com/apache/iceberg/pull/19609) is in review. Any shared convention IceAge relies on, such as a standard blob type for a table's code, will be proposed on the Iceberg dev list rather than assumed.

What v0.1 does, all of it tested against MinIO, two Iceberg REST catalogs and LakeSail 0.8.0. LakeSail is
the Spark Connect engine we test and demo SQL with; it is optional. Pull requests, merges, reverts, diffs and
non-SQL transforms also ran without it on Cloudflare Basin Catalog (see [docs/EXECUTION.md](docs/EXECUTION.md)):

- **Code travels with the data.** Each table snapshot can carry the signed code that built it
  (an Ed25519-signed bundle in a Puffin file), so you can see, diff and re-run what produced any
  version of a table.
- **Data pull requests.** A change is built on an Iceberg branch. The PR shows the code diff, the
  schema diff and a row diff. If the inputs moved since `main` was built, IceAge re-runs `main`'s
  code on the same input snapshots first, so the row diff shows only the effect of the code change.
- **Checks and guardrails.** Quality gates, schema contracts, signed-bundle and approval rules.
  Removing or loosening a gate or contract needs an approval from someone other than the author.
- **Merge, revert, hold.** Merging fast-forwards `main`; a PR whose base moved is marked
  *Out of date* until you update its branch. Revert is one commit that restores data and code.
- **LTS release channels.** Keep a `v1-lts` view or branch on the v1 columns while `main` moves to v2,
  track the readers you register, and refuse to retire a channel while they still read it.
- **Scheduled rebuilds** that skip the commit when the output is unchanged.
- **Web UI** served on port `18095`, an `iceage` CLI, and an audit log with a verifiable hash chain.

See [CHANGELOG.md](CHANGELOG.md) for what each release changed and v0.1's known limitations, and
[docs/ROADMAP.md](docs/ROADMAP.md) for what is planned but not built (A/B and canary releases,
automatic reader capture, multi-replica HA, SSO, AWS). [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)
shows an on-premises install and what a serverless version would take.

---

## Live Platform Walkthrough (Narrated HD Video)

[![IceAge Live Narrated Walkthrough](docs/demo/iceage-walkthrough-preview.gif)](docs/demo/iceage-walkthrough.mp4)

> The video was recorded on an earlier build, before v0.1.0's wording and status changes, and on a
> larger demo workspace than the quickstart seed; the product works the same way but some labels
> and tables differ.
>
> **[Watch / Download the full 3m 27s narrated HD walkthrough with voiceover (`docs/demo/iceage-walkthrough.mp4`, 7.8 MB)](docs/demo/iceage-walkthrough.mp4)**

<details>
<summary><strong>What you can see after <code>iceage demo seed-multibranch</code></strong></summary>

1. **Code & Tables** — `mart.orders_revenue` on `site-a`, built from `raw.orders`, with its signed
   SQL bundle attached to its snapshots and its `cron(*/10 * * * ? *)` schedule
   ([screenshot](docs/demo/iceage-code-tables.png), earlier build).
2. **Commits and Branches** — `mart.orders_revenue`'s snapshots and refs: `main`, the
   `release_v1_0` tag, the `lts_v1` branch and the two PR branches; revert a table to an earlier
   snapshot ([screenshot](docs/demo/iceage-commits-dag.png), earlier build).
3. **Pull Requests and guardrails** — PR #1 (`feat_v2_enrichment`, adds `avg_order_value`) with
   its code, schema and row diff, approved and ready to merge; PR #2 (`hotfix_bad_nulls`) blocked
   by its failing `not_null(revenue)` check ([screenshot](docs/demo/iceage-pull-request.png),
   earlier build).
4. **Release Channels** — `v2-current` on `main`, and `v1-lts` with its compatibility view
   `mart.orders_revenue_v1_lts` and three registered readers at different migration stages.

</details>

---

## Install

- **Container image:** `ghcr.io/javaids33/iceage` (tags `latest`, `0`, `0.1`, `0.1.3`, `0.1.2`, `0.1.1`, `0.1.0`;
  `latest`, `0` and `0.1` point to 0.1.3), public, no login needed:
  `docker pull ghcr.io/javaids33/iceage:0.1.3`. From 0.1.1, the image run on its own needs an auth
  setting before it starts (see [Security Model](#security-model)); the quickstart below sets it.
- **Which version you get:** the published image is v0.1.3. Building with `--build` (as in
  [Try it](#try-it)) gives you `main`. If you run an earlier version, upgrade: v0.1.2 fixed the
  role and audit gaps described in the security notice on the
  [v0.1.1 release](https://github.com/javaids33/iceage/releases/tag/v0.1.1), and v0.1.3 fixes
  further security and correctness bugs (see [CHANGELOG.md](CHANGELOG.md)).
- **Binaries:** binaries for each release are attached on the
  [Releases page](https://github.com/javaids33/iceage/releases).
- **From source:** see [Build and run from source](#2-build-and-run-from-source).

## Try it

Prerequisites: Docker with Compose v2.

```bash
git clone https://github.com/javaids33/iceage && cd iceage
docker compose -f docker-compose.quickstart.yml up -d --build
docker compose -f docker-compose.quickstart.yml exec iceage iceage demo seed-multibranch
# open http://127.0.0.1:18095
```

The first `up -d --build` compiles the Rust binary and the web UI inside Docker and takes several
minutes. Later runs reuse the build cache.

**Skip the build:** run `docker compose -f docker-compose.quickstart.yml up -d` without `--build`.
Compose then uses the published `ghcr.io/javaids33/iceage:latest` image instead of compiling
IceAge; set `ICEAGE_VERSION=0.1.3` to pin a release. If an image with that name is already on your
machine (including one you built with `--build`), Compose uses it; otherwise it pulls it. The small
LakeSail image is still built locally (it installs `pysail` with pip).

The stack is MinIO, two Iceberg REST catalogs, LakeSail and IceAge, all published on `127.0.0.1`
only, with no login (dev mode; see [Security Model](#security-model)). The seed step creates one
table with `main`, an LTS branch, a release tag, a feature PR that is approved and ready to merge,
and a hotfix PR whose checks fail. Running the seed again resets the demo to the same state.
Wait for `curl -fsS http://127.0.0.1:18095/api/healthz` to answer before seeding.

**What to try next**

- Open **Pull Requests**: try to merge PR #2 and see it refused because its `not_null(revenue)`
  check fails, then merge PR #1.
- Open **Commits** and revert `mart.orders_revenue`; the reason you give goes into the audit log.
  **Branches** shows the table's `main`, LTS, tag and PR refs.
- Follow [docs/BRANCHES_AND_RELEASES.md](docs/BRANCHES_AND_RELEASES.md) for review, merge, LTS
  backport and restore, step by step, with the Iceberg refs at each step.
- Point IceAge at a table you already have: [docs/ADOPTING.md](docs/ADOPTING.md).
- [docs/QUICKSTART.md](docs/QUICKSTART.md) has the endpoints, the LTS channels and GitOps.

## Branches, LTS releases and enterprise controls

- **Works on tables you already have.** IceAge speaks the Iceberg REST catalog API (including the
  `/v1/config` handshake and catalog prefix); it has been tested with the Apache Iceberg™ REST
  fixture and Cloudflare Basin Catalog. Existing snapshots show up as history with no import step,
  and the first merged PR attaches the code. [docs/ADOPTING.md](docs/ADOPTING.md) has the measured
  runs, including what they do not do.
- **Other engines keep reading.** Tested readers: PyIceberg 0.12.0, and Spark Connect
  (`pyspark-client` 4.1.4) through LakeSail 0.8.0. JVM Spark, Trino and other engines have not been
  tested with IceAge.
- **Branches and merges you can see.** [docs/BRANCHES_AND_RELEASES.md](docs/BRANCHES_AND_RELEASES.md)
  walks one table through review, merge, LTS backport and restore, and shows the Iceberg refs and
  snapshots at every step.
- **LTS release channels.** Ship `v2-current` while dashboards that cannot migrate keep reading
  `v1-lts`. That is a view over the latest data, limited to the v1 columns, or an Iceberg branch
  that backports write onto with only the v1 columns. You register the readers of a channel (or a
  reader names itself with the `X-IceAge-Consumer` header); IceAge does not discover them on its
  own, so a reader nobody registered is invisible to it. `retire` refuses while a registered reader
  is still on the channel. Sunset policies warn or refuse new registrations; they do not block reads
  at the query engine.
- **Tags.** IceAge refuses to move an existing tag, and the drop-branch endpoint refuses to drop a
  tag (with or without a Spark Connect engine). That holds only for changes made through IceAge:
  any client with write access to the catalog can still move or drop a tag.
- **Deployment as a git branch.** `iceage gitops export` writes catalogs, routes, guardrails,
  workflows, channels, role bindings and public keys to a branch, with secrets replaced by
  placeholders. `iceage gitops import --dry-run` previews a restore.
- **Access control and audit.** Roles (Viewer, Engineer, Approver, Admin), API tokens, an optional
  bootstrap admin token, `ICEAGE_AUTH_MODE=enforced`, independent-approver guardrails, and a SHA-256
  hash-chained audit log with `/api/audit-events/verify`. Every state-changing API route has a
  minimum role (configuration such as catalogs, storage routes, webhooks and plugins needs Admin;
  opening PRs and running workflows needs Engineer; approving and merging needs Approver), and each
  change or refusal is audited. [docs/SECURITY.md](docs/SECURITY.md) lists every route.
- **Tables you do not own (0.2 preview).** Watch a partner's or vendor's Iceberg table: rules
  read each new snapshot's summary and column statistics, without reading data files, and hold a
  suspicious change so your readers, views and builds stay on the snapshot a person accepted.
  Before an upstream PR merges, a canary builds each downstream table's own code on the PR's
  snapshot. [docs/WATCHED_TABLES.md](docs/WATCHED_TABLES.md) has the measured runs.
- **Agents, experimental (0.2 preview).** Off until an admin brings a key for the provider they
  choose (Anthropic, OpenAI, Ollama or an OpenAI-compatible endpoint). They explain a hold and
  coordinate downstream fixes before an upstream merge; they never approve, merge or change a
  verdict. [docs/AGENTS.md](docs/AGENTS.md) says what is sent to the provider and what has not been
  measured yet.
- **Single instance in v0.1.** The scheduler takes a leader lease with a fencing token, so only one
  process fires cron jobs. `ICEAGE_DATABASE_URL` is parsed and probed (`--profile ha` starts
  Postgres), but all state, including the lease, is still stored in SQLite. Run exactly one IceAge
  instance; more than one replica is not supported.

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) separates what has been run from what is still
design. Real AWS (S3 Tables, Glue) has not been tested.

---

## Architecture Overview

```
                      +-----------------------------------+
                      |      iceage (single binary)       |
                      |  CLI + Axum (:18095) + React SPA  |
                      +-----------------+-----------------+
                                        |
        +-------------------------------+-------------------------------+
        |                               |                               |
+-------v--------+             +--------v--------+             +--------v--------+
| iceage-storage |             |   iceage-exec   |             | iceage-cicd/ops |
| object_store   |             | Spark Connect*  |             | Workflows/Hooks |
| (S3/Az/GCS/    |             | Wasmtime WASI   |             | Guardrails/PRs  |
|  MinIO) + REST |             | Polyglot Docker |             | Integrations &  |
| SQLite state   |             | Git provenance  |             | Asset Health    |
+-------+--------+             +--------+--------+             +--------+--------+
        |                               |                               |
        +---------------+---------------+-------------------------------+
                        |
          Quickstart stack (`docker-compose.quickstart.yml`)
          - Catalog A (`site-a`): http://127.0.0.1:18181 -> s3://warehouse/
          - Catalog B (`site-b`): http://127.0.0.1:18182 -> s3://othersite/
          - MinIO Object Store:   http://127.0.0.1:19000
          - LakeSail Spark Conn:  sc://127.0.0.1:15051
```

\* Optional: only SQL transforms, `sql_assert` gates and SQL preview need a Spark Connect engine (tested with LakeSail 0.8.0).

### Workspace Crates (Acyclic DAG)

| Crate | Responsibility |
| --- | --- |
| `iceage-core` | Puffin v1 (`PFA1` + 64 MiB bomb cap), deterministic USTAR bundles & `manifest.json`, Ed25519 keyring (`ACTIVE`, `HISTORICAL_VERIFY_ONLY`, `REVOKED`), cron/EventBridge parser, SQL/path security, `PluginExecutor` trait |
| `iceage-storage` | Multi-cloud `object_store` routing (`storage_routes`), Iceberg REST catalog & view client, Avro/Parquet snapshot reader, Git-style commit DAG & cross-bucket lineage, `.iceage/state.db` SQLite store |
| `iceage-exec` | Spark Connect client for SQL (optional; tested with LakeSail) + native REST/Parquet path when no engine is configured, `wasmtime` WASI sandbox, container-isolated & `dev_fallback` polyglot runners (`python`/`node`/`bash`), connected Git repo commit/diff/`--from-git` |
| `iceage-cicd` | Declarative YAML workflows/actions, branch-protection guardrails, lifecycle hooks (`pre-build`, `pre-merge`, `post-merge` with rollback + hold), alert inbox + HMAC webhooks, data PRs, scheduler, LTS channels, 1-commit revert, `v1`/`v2` migrations |
| `iceage-ops` | Built-in connectors (`object_store`, Postgres, MySQL, HTTP API) with downstream DAG triggering, 0–100 Asset Health scoring, `PluginRegistry` (`cli_jsonrpc`, `wasi`, `http`) |
| `iceage-server` | Axum REST API (`:18095`), `rust-embed` React/Vite/TS SPA, background cron & health loop |
| `iceage-cli` | `iceage` CLI binary (subcommands below, `--json`, `--state-db`, `--api-url`) |
| `iceage-playground` | The browser playground: IceAge's review rules over in-memory SQL tables, compiled to WebAssembly. Not part of the server |

---

## Quickstart

### 1. Docker Compose

Use `docker-compose.quickstart.yml`, as in [Try it](#try-it). It is self-contained: MinIO, both
Iceberg REST catalogs, LakeSail and IceAge, with nothing else to start first.

To run Python, Node and Bash transforms in the container sandbox (`--network=none --read-only
--cap-drop=ALL`) instead of `dev_fallback`, uncomment the `/var/run/docker.sock` and shared temp
volume mounts in the compose file and set `ICEAGE_SHARED_TMP_DIR`. Mounting the Docker socket
gives the IceAge container control of the host's Docker daemon.

Sandboxed code runs as `65534:65534` (nobody) by default, never root. Set `ICEAGE_CONTAINER_USER` to a
`uid:gid` to change it.

> **Advanced / development:** `docker-compose.yml` runs IceAge alone and joins an external Docker
> network named `exectable_default` (a legacy name, kept for compatibility) where it expects MinIO,
> the two Iceberg REST catalogs and LakeSail to be running already. It is not needed to evaluate
> IceAge.

### 2. Build and run from source

Prerequisites: **Rust (stable)** and **Node.js 20+**. `protoc` is not needed: the Spark Connect
messages IceAge uses are defined directly in Rust.

From the repository root:

```bash
# 1. Build the Web UI bundle (embedded into the Rust binary)
cd web && npm ci && npm run build && cd ..

# 2. Build the single release binary
cargo build --release

# 3. Start IceAge (connects to local stack defaults: 18181, 18182, 19000, 15051)
./target/release/iceage serve --bind 127.0.0.1:18095
```

The defaults below are the ports the quickstart stack publishes, so a source build can run against
it (stop the stack's `iceage` service first, or pick another `--bind` port).

Default host endpoints (overridable via `ICEAGE_CATALOG_A_URI`, `ICEAGE_CATALOG_B_URI`, `ICEAGE_S3_ENDPOINT`, `ICEAGE_SAIL_REMOTE`, or `EXT_*` env vars, or `iceage.yaml`):
- `site-a`: `http://127.0.0.1:18181` (`s3://warehouse/`, LakeSail `sc://127.0.0.1:15051`)
- `site-b`: `http://127.0.0.1:18182` (`s3://othersite/`, direct Iceberg REST + Arrow/Parquet parity)
- MinIO: `http://127.0.0.1:19000` (`admin` / `password`)

---

## CLI Reference

Global flags: `--catalog <id>`, `--json`, `--state-db <path>`, `--api-url <url>` (`ICEAGE_API_URL`; `diff`, `run`, `pr ab`, `pr open --bundle`, `guardrails check` and `hooks test` have no remote form and fail with an error when it is set).

| Command | Purpose |
| --- | --- |
| `iceage status` | Overview of catalogs, storage routes, tables, holds, open PRs, alerts, and health |
| `iceage log <table_fqn> [--limit N] [--with-git]` | Reconstructed Git-style Iceberg commit DAG, Puffin versions, signers, and Git provenance |
| `iceage diff <table_fqn> --base <ref> --head <ref>` | Code diff + schema diff + LakeSail `EXCEPT ALL` (or Arrow) row diff |
| `iceage pr <list\|open\|show\|approve\|merge\|close\|update-branch\|recheck\|ab>` | Manage data PRs (`--from-git <repo>:<ref>`); `ab` opens one PR per candidate for side-by-side review |
| `iceage revert <table_fqn> [--snapshot <id> \| --run <id>]` | 1-commit `rollback_to_snapshot` restoring both data and Puffin code together |
| `iceage migrate <list\|create\|advance\|retire>` | Dual-version (`v1` + `v2`) compatibility-view and dual-table migrations with sunset tracking |
| `iceage run <bundle_or_table> [--branch <name>]` | Execute SQL/WASM/exec bundle or CI/CD workflow |
| `iceage sync` / `iceage integrations <list\|add\|run\|history>` | Configure & run object-store, Postgres, MySQL, and HTTP connectors |
| `iceage health [table_fqn] [--eval]` | Compute and inspect 0–100 Asset Health scores (freshness, quality, contract, maintenance) |
| `iceage guardrails <list\|set\|check>` | Configure branch-protection policies (`require_signed_bundle`, `schema_change_policy`, etc.) |
| `iceage hooks <list\|add\|remove\|test>` | Manage `pre-build`, `pre-merge`, `post-merge`, `pre-rollback`, `post-rollback` hooks |
| `iceage alerts <list\|ack\|resolve\|webhooks\|test-webhook>` | Inspect alerts and test HMAC-signed HTTP webhooks |
| `iceage keys <list\|generate\|import\|trust\|rotate\|revoke\|export>` | Manage Ed25519 keyring (`ACTIVE`, `HISTORICAL_VERIFY_ONLY`, `REVOKED`) |
| `iceage plugins <list\|discover\|enable\|disable\|run>` | Discover and execute plugins (`dbt-iceage`, custom extensions) |
| `iceage channels <list\|create\|show\|backport\|promote\|retire\|consumers\|heartbeat\|mark-migrated>` | LTS and release channels: registered readers, backports, and retiring a channel |
| `iceage gitops <export\|diff\|import>` | Export settings to a git branch or directory with secrets replaced by placeholders; preview (`diff`, `import --dry-run`) and apply a restore |
| `iceage audit <list\|verify>` | List audit events and verify the hash chain |
| `iceage demo seed-multibranch` | Reset and seed the quickstart demo (`mart.orders_revenue`, branches, LTS channels, two PRs) |
| `iceage serve [--bind 127.0.0.1:18095]` | Launch Axum REST API + embedded React/TS Web UI + background scheduler |

---

## Multi-Cloud Storage (`storage_routes`)

IceAge routes every object-store URI (`s3://`, `gs://`, `az://`, `abfss://`, `file:///`) by longest `prefix` match via `object_store`. Only MinIO (S3-compatible) has been run; the AWS, Azure and GCP options below are configuration the `object_store` crate supports, not tested deployments. See [`iceage.example.yaml`](iceage.example.yaml):

- **AWS S3:** IAM Role / STS `AssumeRole`, IRSA web identity tokens, or IMDSv2.
- **Azure Blob / ADLS Gen2:** Managed Identity, Azure CLI, or Service Principal.
- **GCP Cloud Storage:** Workload Identity / ADC or Service Account JSON.
- **MinIO / S3-compatible:** Path-style S3 endpoints (`s3://warehouse/`, `s3://othersite/`, `s3://jobs/`).

All credential fields (`secret_access_key`, `client_secret`, `sa_key_json`, webhook secrets) are masked in API responses (`***`) and scrubbed from logs.

---

## Security Model

To report a vulnerability, use GitHub's private reporting (**Security** tab, **Report a
vulnerability**), not a public issue. See [.github/SECURITY.md](.github/SECURITY.md) for supported
versions and what to expect.

1. **Ed25519 Signed Bundles & Keyring Lifecycle:**
   - Bundles are deterministic USTAR tars hashed with SHA-256 and signed with Ed25519.
   - Keys transition through `ACTIVE` -> `HISTORICAL_VERIFY_ONLY` -> `REVOKED`.
   - Signature, SHA-256 digest, and anti-downgrade property cross-checks run *before* unpacking any tar bytes.
2. **Puffin Bounds & Path Safety:**
   - Enforces `64 MiB` zstd decompression bomb caps, offset/footer bounds, and `1024` blob caps.
   - Tar unpacking rejects `..`, absolute paths, symlinks, and hardlinks.
   - Puffin `blob-metadata` omits the code blob type `rustlake-table-code-v1` (a legacy wire name, kept for compatibility) in Iceberg `metadata.json` for PyIceberg `0.12` compatibility.
3. **Execution Sandboxes:**
   - **WASI (`wasmtime`):** Zero network, no host env vars, read-only `/in` Arrow IPC directory, deterministic fuel limit, a wall-clock limit (the transform's `timeout_secs`, default 30 s), and a `512 MiB` cap on the module's total memory.
   - **Polyglot (`python`, `node`, `bash`):** Container-isolated via `docker run --network=none --read-only --cap-drop=ALL --security-opt=no-new-privileges --memory=512m --pids-limit=64`. When Docker is unavailable the run fails, unless `ICEAGE_POLYGLOT_SANDBOX=dev_fallback` is set: then IceAge runs an explicitly flagged `dev_fallback` mode with cleared host environment and surfaces a warning badge in logs and UI. A fallback script runs as the IceAge process, next to its state database and signing keys, so use it for local evaluation only.
   - **The quickstart uses `dev_fallback`** (`ICEAGE_POLYGLOT_SANDBOX=dev_fallback`): scripts run as
     ordinary processes inside the IceAge container, without the container sandbox. The container
     sandbox needs the Docker socket mounted into IceAge (see [Docker Compose](#1-docker-compose)).
4. **Post-Merge Rollback:**
   - If a `critical: true` `post-merge` hook or manifest `after` rule fails, IceAge rolls each PR target back to its pre-merge snapshot, sets `table-code.hold=true` to pause cron overwrites, and emits a critical alert + webhook. Each table is a separate Iceberg commit: a multi-table merge or rollback is not atomic across tables.

5. **Authentication modes (`ICEAGE_AUTH_MODE`):**
   - **`dev_header` (the default) is for local evaluation only.** There is no login: a request with
     no credentials runs as `local-dev` with the Admin role, and the `X-IceAge-Actor` and
     `X-IceAge-Role` headers let a caller claim any name and role. Anyone who can reach the port can
     act as anyone, including approving a PR under another person's name, which defeats
     `require_independent_approver`. Role checks still run, but against the claimed role.
   - **`enforced` is for shared use.** Every `/api/*` request except `/api/healthz` and
     `/api/auth/config` needs `Authorization: Bearer` with an API token (`iceage_pat_…`, stored as a
     SHA-256 hash and carrying a role) or the `ICEAGE_BOOTSTRAP_ADMIN_TOKEN` value. Pull requests
     and approvals are recorded under the token's identity: the API refuses an `author` or
     `approver` that names someone else. Each `POST`/`PUT`/`DELETE` route needs a minimum role
     (Viewer, Engineer, Approver or Admin; see [docs/SECURITY.md](docs/SECURITY.md)), checked in one
     place that refuses any route without a policy. Create the first token with the bootstrap token,
     then remove it.
   - **Browsers:** the API allows no cross-origin access unless `ICEAGE_CORS_ALLOWED_ORIGINS` lists
     an origin, and a state-changing request whose `Origin` is another site is refused. The bundled
     UI (same origin), `curl` and the CLI are unaffected.
   - **SQL preview** (Viewer) sends SQL to the Spark Connect engine, so it accepts only a single
     read-only query: no comments, a first token of `SELECT`, `WITH`, `VALUES` or `(`, no
     statement verb anywhere in the text, and it must parse, with Spark's quoting rules, as one
     query with no statement nested in it. Each query is audited. See
     [docs/SECURITY.md](docs/SECURITY.md#sql-preview) for what is refused.
   - **The local CLI without `--api-url` is admin/local-only.** It writes the state database
     directly, so anyone who can run it on that file controls IceAge. `iceage pr approve` in that
     mode refuses the PR's author and records an audit event (`local_cli`, with the OS user); other
     local-mode writes are not audited. With `--api-url` and a token the CLI goes through the API.
   - These are the only two modes. OIDC and GitHub settings (`ICEAGE_OIDC_*`,
     `ICEAGE_GITHUB_CLIENT_ID`) are read and shown by the API, but IceAge does not verify OIDC tokens
     in v0.1. There is no TLS in the binary; put a TLS-terminating proxy in front.
   - **Startup check:** with `dev_header`, `iceage serve` refuses to start on a non-loopback address
     (for example `0.0.0.0`, which the Docker image uses) and says why. Set
     `ICEAGE_AUTH_MODE=enforced`, bind to `127.0.0.1`, or, for local evaluation only, set
     `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1`. With that opt-in the server logs a warning at startup and
     again at most every five minutes while requests arrive. The quickstart compose file sets the
     opt-in and publishes every port on `127.0.0.1` only.
6. **Secrets at rest:**
   - Catalog credentials (bearer tokens, OAuth client secrets) and storage-route secrets are stored
     in plain text in the SQLite state database (`$ICEAGE_DATA_DIR/.iceage/state.db`). API responses
     mask them and logs redact them, but anyone who can read that file can read them. Restrict the
     file and its volume to the IceAge user, keep it off shared disks and out of unencrypted
     backups, and prefer workload identity (IAM roles, managed identity) over static keys where the
     route supports it.
7. **Audit log:**
   - Every state-changing API call appends an event to a SHA-256 hash chain: who (identity, role,
     auth method), what (action, resource, catalog), the outcome (`SUCCESS`, `FAILED` or `DENIED`)
     and the reason. Refusals are recorded too: a caller below the route's role, a self-approval, a
     guardrail block. Request bodies are stored with secrets (webhook secrets, catalog credentials,
     tokens) replaced by `***`. Not recorded: requests with no valid credential (401), reads, the
     background scheduler, and local-CLI writes other than `pr approve`. The route table is in
     [docs/SECURITY.md](docs/SECURITY.md).
   - `GET /api/audit-events/verify` finds the first event that no longer matches the chain.
   - The chain is unkeyed and has no external anchor: someone with write access to the database can
     rewrite events and recompute every hash after them, and `verify` will still pass. For evidence
     outside IceAge, export the log regularly (`GET /api/audit-events?limit=1000`, which includes
     each event's `prev_hash` and `event_hash`) and record the `head_hash` from `verify` somewhere
     IceAge cannot write.

---

## Plugin Ecosystem (`plugins/dbt-iceage/`)

IceAge supports external extensions via three transports:
- `cli_jsonrpc` (1-line JSON-RPC 2.0 over `stdin`/`stdout`)
- `wasi` (sandboxed `.wasm` module)
- `http` (webhook microservice)

See [`plugins/dbt-iceage/README.md`](plugins/dbt-iceage/README.md) for the full plugin specification and starter **dbt adapter** (`sample_project/` with `stg_orders` -> `mart_orders_summary` and schema tests compiled to IceAge SQL bundles and gates).

---

## Verification

```bash
# Unit & integration tests
cargo test --workspace

# Web UI build check
cd web && npm run build

# Starter plugin smoke test (on Windows, use `python` instead of `python3`)
echo '{"jsonrpc":"2.0","id":"1","method":"execute_action","params":{"action":"compile_and_test","inputs":{},"context":{}}}' \
  | python3 plugins/dbt-iceage/run.py --iceage-plugin
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Apache, Apache Iceberg, and the Iceberg logo are trademarks of The Apache Software Foundation.
