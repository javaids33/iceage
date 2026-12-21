<p align="center">
  <img src="assets/iceage-logo.svg" alt="IceAge — Executable Iceberg Git & CI/CD Platform" width="320" />
</p>

# IceAge (`iceage`)

**Git-native CI/CD, Data Pull Requests, Executable Iceberg Tables, Data Integrations, and Asset Health Monitoring in a single Rust binary.**

IceAge unifies **Iceberg Git** (snapshots, branches, Puffin `rustlake-table-code-v1` code bundles, Ed25519 keyring verification), **GitHub Workflows/Actions-style CI/CD**, **A/B branch testing**, **WASI WebAssembly & container-isolated polyglot execution**, **LakeSail Spark Connect SQL**, **built-in Data Integrations**, and **Asset Health observability** across AWS S3, Azure Blob Storage, GCP Cloud Storage, MinIO, and Iceberg REST catalogs—all embedded with a React/TypeScript GitHub-style Web UI served on port `18095`.

---

## Live Platform Walkthrough (Narrated HD Video)

[![IceAge Live Narrated Walkthrough](docs/demo/iceage-walkthrough-preview.gif)](docs/demo/iceage-walkthrough.mp4)

> **[Watch / Download the full 3m 27s narrated HD walkthrough with voiceover (`docs/demo/iceage-walkthrough.mp4`, 7.8 MB)](docs/demo/iceage-walkthrough.mp4)** — recorded live against IceAge (`:18095`), MinIO (`s3://warehouse/` + `s3://othersite/`), Iceberg REST (`site-a` + `site-b`), LakeSail, Wasmtime, and the `dbt-iceage` plugin. Re-record anytime with `python scripts/record_demo.py`.
>
> *Tip for native inline GitHub playback with audio:* because `docs/demo/iceage-walkthrough.mp4` is under GitHub's 10 MB upload cap, you can drag-and-drop it directly into GitHub's web editor on this `README.md` to turn it into an inline HTML5 `<video>` player.

<details>
<summary><strong>Walkthrough Chapters & Screenshots</strong></summary>

1. **Multi-Catalog & Multi-Bucket Explorer** — Browse `site-a` (`s3://warehouse/`) and `site-b` (`s3://othersite/`), live schemas, embedded Puffin executables, and cron schedules ([screenshot](docs/demo/iceage-code-tables.png)).
2. **Git-Style Commit DAG & 1-Click Revert** — Full Iceberg snapshot history showing Python v1, Rust-WASM v2, 5-language branches, and atomic rollbacks ([screenshot](docs/demo/iceage-commits-dag.png)).
3. **Planned Releases & Live A/B CI/CD Pipeline** — Engineer pushes a planned release + cron schedule onto an isolated Iceberg branch, signs with Ed25519, builds on LakeSail, and runs declarative YAML workflows ([screenshot](docs/demo/iceage-cicd-pipeline.png)).
4. **Data Pull Requests & Guardrails** — Side-by-side code diff, schema check, LakeSail `EXCEPT ALL` row diff, guardrail verdict, and approvals ([screenshot](docs/demo/iceage-pull-request.png)).
5. **Cross-Schema Lineage & Dual-Version Migrations** — Blast-radius graph + zero-downtime `v1` -> `v2` compatibility views and sunset tracking ([screenshot](docs/demo/iceage-lineage-migrations.png)).
6. **Data Integrations & 0–100 Asset Health** — Built-in object-store/DB/HTTP connectors + live freshness, quality, contract, and maintenance scores ([screenshot](docs/demo/iceage-asset-health.png)).
7. **Plugin Ecosystem (`dbt-iceage`) & Multi-Cloud Settings** — Live `dbt-iceage` JSON-RPC compilation/testing + Guardrails, Lifecycle Hooks, Ed25519 Keyring, Git links, Alert Webhooks, and AWS S3 / Azure ADLS / GCP GCS / MinIO storage routing ([screenshot](docs/demo/iceage-settings-multicloud.png)).

</details>

---

## Try it in one command

```bash
docker compose -f docker-compose.quickstart.yml up -d --build
docker compose -f docker-compose.quickstart.yml exec iceage iceage demo seed-multibranch
# open http://127.0.0.1:18095
```

This brings up MinIO, two Iceberg REST catalogs, LakeSail and IceAge, then seeds one table with
`main`, an LTS branch, a release tag, a READY feature PR and a BLOCKED hotfix PR.
[docs/QUICKSTART.md](docs/QUICKSTART.md) has the details.

## Branches, LTS releases and enterprise controls

- **Branches and merges you can see.** [docs/BRANCHES_AND_RELEASES.md](docs/BRANCHES_AND_RELEASES.md)
  walks one table through review, merge, LTS backport and restore, and shows the Iceberg refs and
  snapshots at every step.
- **LTS release channels.** Ship `v2-current` while dashboards that cannot migrate keep reading
  `v1-lts`. That is a view over the latest data, limited to the v1 columns. Consumer heartbeats
  record who still reads v1, and sunset policies plus `retire` refuse to strand anyone.
- **Deployment as a git branch.** `iceage gitops export` writes catalogs, routes, guardrails,
  workflows, channels, role bindings and public keys to a branch, with secrets replaced by
  placeholders. `iceage gitops import --dry-run` previews a restore.
- **Access control and audit.** Roles (Viewer, Engineer, Approver, Admin), API tokens, an optional
  bootstrap admin token, `ICEAGE_AUTH_MODE=enforced`, independent-approver guardrails, and a SHA-256
  hash-chained audit log with `/api/audit-events/verify`.
- **HA groundwork, not HA yet.** The scheduler takes a leader lease with a fencing token, so only one
  process fires cron jobs. `ICEAGE_DATABASE_URL` is parsed and probed (`--profile ha` starts
  Postgres), but all state, including the lease, is still stored in SQLite. Running more than one
  replica is not supported yet.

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
| object_store   |             | LakeSail gRPC   |             | Workflows/Hooks |
| (S3/Az/GCS/    |             | Wasmtime WASI   |             | Guardrails/PRs  |
|  MinIO) + REST |             | Polyglot Docker |             | Integrations &  |
| SQLite state   |             | Git provenance  |             | Asset Health    |
+-------+--------+             +--------+--------+             +--------+--------+
        |                               |                               |
        +---------------+---------------+-------------------------------+
                        |
          Live Stack (`exectable_default`)
          - Catalog A (`site-a`): http://127.0.0.1:18181 -> s3://warehouse/
          - Catalog B (`site-b`): http://127.0.0.1:18182 -> s3://othersite/
          - MinIO Object Store:   http://127.0.0.1:19000
          - LakeSail Spark Conn:  sc://127.0.0.1:15051
```

### Workspace Crates (Acyclic DAG)

| Crate | Responsibility |
| --- | --- |
| `iceage-core` | Puffin v1 (`PFA1` + 64 MiB bomb cap), deterministic USTAR bundles & `manifest.json`, Ed25519 keyring (`ACTIVE`, `HISTORICAL_VERIFY_ONLY`, `REVOKED`), cron/EventBridge parser, SQL/path security, `PluginExecutor` trait |
| `iceage-storage` | Multi-cloud `object_store` routing (`storage_routes`), Iceberg REST catalog & view client, Avro/Parquet snapshot reader, Git-style commit DAG & cross-bucket lineage, `.iceage/state.db` SQLite store |
| `iceage-exec` | LakeSail Spark Connect gRPC bridge + non-Sail Arrow parity, `wasmtime` WASI sandbox, container-isolated & `dev_fallback` polyglot runners (`python`/`node`/`bash`), connected Git repo commit/diff/`--from-git` |
| `iceage-cicd` | Declarative YAML workflows/actions, branch-protection guardrails, lifecycle hooks (`pre-build`, `pre-merge`, `post-merge` atomic auto-rollback + hold), alert inbox + HMAC webhooks, Data PRs, A/B branches, 1-commit revert, `v1`/`v2` migrations |
| `iceage-ops` | Built-in connectors (`object_store`, Postgres, MySQL, HTTP API) with downstream DAG triggering, 0–100 Asset Health scoring, `PluginRegistry` (`cli_jsonrpc`, `wasi`, `http`) |
| `iceage-server` | Axum REST API (`:18095`), `rust-embed` React/Vite/TS SPA, background cron & health loop |
| `iceage-cli` | `iceage` CLI binary (`15` subcommands, `--json`, `--state-db`, `--api-url`) |

---

## Quickstart

### 1. Run via Docker Compose (Joining `exectable_default`)

Make sure the parent demo stack (`../deploy/compose.yaml`) is running so the external `exectable_default` network, MinIO, Iceberg REST (`site-a`, `site-b`), and LakeSail are live:

```bash
cd iceage
docker compose -f docker-compose.yml up -d --build
```

Open the Web UI at **http://127.0.0.1:18095**.

`iceage/docker-compose.yml` joins `exectable_default` without duplicating MinIO, Iceberg REST, or LakeSail. To enable container-isolated (`--network=none --read-only --cap-drop=ALL`) polyglot execution from inside the IceAge container, uncomment the `/var/run/docker.sock` and shared temp volume mounts in `docker-compose.yml`.

### 2. Build & Run Locally from Source

Prerequisites: **Rust (stable)**, **Node.js 20+**, and `protoc` (Protocol Buffers compiler).

```bash
cd iceage

# 1. Build the Web UI bundle (embedded into the Rust binary)
cd web && npm ci && npm run build && cd ..

# 2. Build the single release binary
cargo build --release

# 3. Start IceAge (connects to local stack defaults: 18181, 18182, 19000, 15051)
./target/release/iceage serve --bind 127.0.0.1:18095
```

Default host endpoints (overridable via `ICEAGE_CATALOG_A_URI`, `ICEAGE_CATALOG_B_URI`, `ICEAGE_S3_ENDPOINT`, `ICEAGE_SAIL_REMOTE`, or `EXT_*` env vars, or `iceage.yaml`):
- `site-a`: `http://127.0.0.1:18181` (`s3://warehouse/`, LakeSail `sc://127.0.0.1:15051`)
- `site-b`: `http://127.0.0.1:18182` (`s3://othersite/`, direct Iceberg REST + Arrow/Parquet parity)
- MinIO: `http://127.0.0.1:19000` (`admin` / `password`)

---

## CLI Reference

Global flags: `--catalog <id>`, `--json`, `--state-db <path>`, `--api-url <url>` (`ICEAGE_API_URL`).

| Command | Purpose |
| --- | --- |
| `iceage status` | Overview of catalogs, storage routes, tables, holds, open PRs, alerts, and health |
| `iceage log <table_fqn> [--limit N] [--with-git]` | Reconstructed Git-style Iceberg commit DAG, Puffin versions, signers, and Git provenance |
| `iceage diff <table_fqn> --base <ref> --head <ref>` | Code diff + schema diff + LakeSail `EXCEPT ALL` (or Arrow) row diff |
| `iceage pr <list\|open\|show\|approve\|merge\|close\|ab>` | Manage single/multi-table Data PRs & A/B branches (`--from-git <repo>:<ref>`) |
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
| `iceage serve [--bind 127.0.0.1:18095]` | Launch Axum REST API + embedded React/TS Web UI + background scheduler |

---

## Multi-Cloud Storage (`storage_routes`)

IceAge routes every object-store URI (`s3://`, `gs://`, `az://`, `abfss://`, `file:///`) by longest `prefix` match via `object_store`. See [`iceage.example.yaml`](iceage.example.yaml) for ready-to-adapt configurations:

- **AWS S3:** IAM Role / STS `AssumeRole`, IRSA web identity tokens, or IMDSv2.
- **Azure Blob / ADLS Gen2:** Managed Identity, Azure CLI, or Service Principal.
- **GCP Cloud Storage:** Workload Identity / ADC or Service Account JSON.
- **MinIO / S3-compatible:** Path-style S3 endpoints (`s3://warehouse/`, `s3://othersite/`, `s3://jobs/`).

All credential fields (`secret_access_key`, `client_secret`, `sa_key_json`, webhook secrets) are masked in API responses (`***`) and scrubbed from logs.

---

## Security Model

1. **Ed25519 Signed Bundles & Keyring Lifecycle:**
   - Bundles are deterministic USTAR tars hashed with SHA-256 and signed with Ed25519.
   - Keys transition through `ACTIVE` -> `HISTORICAL_VERIFY_ONLY` -> `REVOKED`.
   - Signature, SHA-256 digest, and anti-downgrade property cross-checks run *before* unpacking any tar bytes.
2. **Puffin Bounds & Path Safety:**
   - Enforces `64 MiB` zstd decompression bomb caps, offset/footer bounds, and `1024` blob caps.
   - Tar unpacking rejects `..`, absolute paths, symlinks, and hardlinks.
   - Puffin `blob-metadata` omits `rustlake-table-code-v1` in Iceberg `metadata.json` for PyIceberg `0.12` compatibility.
3. **Zero-Trust Execution Sandboxes:**
   - **WASI (`wasmtime`):** Zero network, no host env vars, read-only `/in` Arrow IPC directory, deterministic fuel limit, and `512 MiB` memory cap.
   - **Polyglot (`python`, `node`, `bash`):** Container-isolated via `docker run --network=none --read-only --cap-drop=ALL --security-opt=no-new-privileges --memory=512m --pids-limit=64`. When Docker is unavailable and `allow_dev_fallback` is enabled, IceAge runs an explicitly flagged `dev_fallback` mode with cleared host environment and surfaces a warning badge in logs and UI.
4. **Atomic Post-Merge Safety:**
   - If a `critical: true` `post-merge` hook or manifest `after` rule fails, IceAge automatically rolls back **all** PR targets to their pre-merge snapshots, sets `table-code.hold=true` to pause cron overwrites, and emits a critical alert + webhook.

5. **Access Control & Audit:**
   - API tokens (`iceage_pat_…`, stored as SHA-256 hashes) carry a role. With `ICEAGE_AUTH_MODE=enforced`, every request needs one.
   - An approval is recorded under the caller's authenticated identity. With `require_independent_approver`, a PR's author cannot approve it.
   - State-changing calls append to a SHA-256 hash-chained audit log. `GET /api/audit-events/verify` finds the first altered event.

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

# Starter plugin smoke test
echo '{"jsonrpc":"2.0","id":"1","method":"execute_action","params":{"action":"compile_and_test","inputs":{},"context":{}}}' \
  | python3 plugins/dbt-iceage/run.py --iceage-plugin
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
