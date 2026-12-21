# IceAge 60-Second Quickstart

Stand up a complete, self-contained **IceAge** stack locally — MinIO object storage (`s3://warehouse/`, `s3://othersite/`, `s3://jobs/`), two independent Apache Iceberg REST catalogs (`site-a` and `site-b`), a LakeSail Spark Connect compute server, and the single-binary IceAge server with its embedded React Web UI — in one command, with zero external networks or cloud accounts required.

---

## 1. Launch the Standalone Stack

Prerequisites: **Docker** with Compose v2 (`docker compose version`).

```bash
docker compose -f docker-compose.quickstart.yml up -d --build
```

> **Note:** Do not pass `--no-deps` when starting or restarting services; letting Compose manage dependencies ensures `minio-init` creates the buckets before `iceberg-rest` and `sail` connect.

Wait for the healthcheck to report `ok`:

```bash
curl -fsS http://127.0.0.1:18095/api/healthz
```

### Local Endpoints

| Service | URL / Address | Credentials / Notes |
| --- | --- | --- |
| **IceAge Web UI & REST API** | `http://127.0.0.1:18095` | Embedded React SPA + `/api/*` |
| **MinIO S3 API** | `http://127.0.0.1:19000` | `admin` / `password` (`cgr.dev/chainguard/minio:latest`) |
| **MinIO Console** | `http://127.0.0.1:19001` | `admin` / `password` |
| **Iceberg REST (`site-a`)** | `http://127.0.0.1:18181` | Warehouse `s3://warehouse/` |
| **Iceberg REST (`site-b`)** | `http://127.0.0.1:18182` | Warehouse `s3://othersite/` (direct REST + Arrow parity) |
| **LakeSail Spark Connect** | `sc://127.0.0.1:15051` | `SAIL_MODE=local-cluster`, catalog `lake` |

---

## 2. Seed the Multi-Branch Iceberg Demo Workspace

Populate `site-a` with signed executable Iceberg tables, multiple concurrent Iceberg branches, an open Data Pull Request, and a failing-quality-gate hotfix branch:

```bash
docker compose -f docker-compose.quickstart.yml exec iceage \
  iceage demo seed-multibranch
```

If you built the `iceage` binary locally instead of using Docker, run it directly against the running stack:

```bash
iceage --api-url http://127.0.0.1:18095 demo seed-multibranch
```

Open **http://127.0.0.1:18095** to explore:
- **Code & Tables** — Inspect schemas, embedded Ed25519-signed Puffin code bundles (`rustlake-table-code-v1`), and active schedules across `site-a` and `site-b`.
- **Commits & Branches** — Inspect the Git-style Iceberg snapshot DAG across all seeded branches and trigger 1-click atomic rollbacks.
- **Pull Requests** — Review side-by-side code diffs, schema evolution verdicts, and LakeSail `EXCEPT ALL` row diffs before merging.

### Multi-Branch Iceberg State Diagram

After `iceage demo seed-multibranch`, `mart.orders_revenue` has three snapshots and five refs. The
branches share the v1 snapshot's data files; each branch only adds its own snapshot.

```mermaid
flowchart LR
    v1["v1 snapshot · day, orders, revenue"]
    v2["v2 snapshot · + avg_order_value"]
    bad["NULL revenue snapshot"]
    v1 --> v2
    v1 --> bad
    main(["main"]) -.-> v1
    tag(["tag release_v1_0"]) -.-> v1
    lts(["lts_v1 · v1-lts channel"]) -.-> v1
    feat(["feat_v2_enrichment · PR #1 READY"]) -.-> v2
    hot(["hotfix_bad_nulls · PR #2 BLOCKED"]) -.-> bad
```

- **`main`**: what plain queries read. Protected by the `table:mart.orders_revenue` guardrail:
  signed bundle, passing gates, schema changes need approval, and the author cannot self-approve.
- **`release_v1_0`** (tag) and **`lts_v1`** (branch): the v1 release. They stay on the v1 snapshot after
  v2 merges.
- **`feat_v2_enrichment`**: PR #1. Merging it fast-forwards `main` to the v2 snapshot.
- **`hotfix_bad_nulls`**: PR #2. Its `not_null(revenue)` gate failed on the branch, so merge is refused
  and `main` never sees the bad rows.

For the full walk-through (review, merge, LTS backport, GitOps restore, audit) with the real refs at
each step, see [BRANCHES_AND_RELEASES.md](BRANCHES_AND_RELEASES.md).

---

## 3. LTS Release Channels & Consumer Capture Guide

IceAge decouples **table evolution** from **consumer upgrade schedules** using named **Release Channels** mapped to Iceberg branches/tags and dual-version compatibility views:

| Channel | Pinned Iceberg Ref | Audience | Upgrade Policy |
| --- | --- | --- | --- |
| **`v1-lts`** | `lts_v1` | Legacy BI dashboards, regulated finance reports | Frozen `v1` schema; security/bug fixes only; tracked sunset date |
| **`v2-current`** | `main` | Standard production analytics & downstream pipelines | Default stable channel; receives approved Data PR merges |
| `canary` (optional, not seeded) | a feature branch | Shadow pipelines, A/B evaluators | Create with `iceage channels create --tier CANARY` |

### Typical Consumer Workflow

1. **Pin consumers to a channel rather than an unversioned table path:**
   - Query `lts_v1` (`v1-lts` compatibility view or branch ref) for legacy jobs requiring zero schema drift.
   - Query `main` (`v2-current`) for standard workloads.
   - Query a feature branch (for example `VERSION AS OF 'feat_v2_enrichment'`) for shadow validation.
2. **Capture active consumer dependencies before retiring a schema:**
   - Register compatibility-view or dual-table migrations (`iceage migrate create --name orders-v1-to-v2 --v1 analytics.orders_v1 --v2 analytics.orders_v2 --mode compat_view --sunset 2027-03-01`).
   - Track consumer read estimates and blast-radius lineage (`iceage status`, **Lineage & Migrations** tab) so no downstream job is silently orphaned when `v1-lts` approaches sunset.
3. **Promote or roll back atomically:**
   - Merge a Data PR (`iceage pr merge <id>`) to advance `v2-current` (`main`).
   - If a `critical: true` post-merge check fails, IceAge automatically reverts all target tables to their pre-merge snapshots, sets `table-code.hold=true` to pause scheduled runs, and dispatches an HMAC-signed webhook alert.
   - Manually roll back both data rows and attached Puffin code in one command:
     ```bash
     iceage revert <table_fqn> --snapshot <snapshot_id>
     ```

---

## 4. GitOps Full-Deployment Export & Import

IceAge treats its entire control-plane configuration (catalog definitions, multi-cloud `storage_routes`, branch-protection guardrails, lifecycle hooks, CI/CD workflows, data integrations, release channels, migrations, and public keyring metadata) as **declarative GitOps state**.

### Secret-Safe Export to a Git Branch

Export the active deployment state into a clean Git branch for peer review, disaster recovery, or promotion from `staging` to `prod`:

```bash
# Export full declarative IceAge state to a Git branch (secrets are masked / env-referenced)
iceage gitops export \
  --repo gitops-demo-repo \
  --branch gitops/prod-snapshot \
  --message "chore(iceage): export v0.1.0 control-plane state"
```

What is exported (and what is never exported):
- **Included:** Catalog URIs & warehouse paths, `storage_routes` with `${ENV_VAR}` placeholders, guardrails, lifecycle hooks, YAML workflows, release channel mappings, migrations, and **public** Ed25519 keyring entries (`key_id`, `public_key_hex`, `status`).
- **Strictly excluded:** Private Ed25519 `.key` files, raw cloud credentials (`AWS_SECRET_ACCESS_KEY`, `AZURE_CLIENT_SECRET`, GCP service account JSON), and webhook secrets.

### Idempotent Import into a Target Environment

Apply the reviewed Git branch onto a new or recovered IceAge instance:

```bash
# Preview changes without mutating state
iceage gitops import \
  --repo gitops-demo-repo \
  --git-ref gitops/prod-snapshot \
  --dry-run

# Apply idempotently
iceage gitops import \
  --repo gitops-demo-repo \
  --git-ref gitops/prod-snapshot

# Or from a plain checkout of the branch (e.g. on a new machine)
iceage gitops import --dir ./restore
```

---

## 5. Optional: HA Control-Plane Testing with PostgreSQL

By default, `docker-compose.quickstart.yml` runs IceAge with its embedded SQLite WAL store (`/var/lib/iceage/.iceage/state.db`). To test the multi-replica PostgreSQL control plane and leader-lease scheduler locally, enable the `ha` profile:

```bash
ICEAGE_HA_ENABLED=true \
ICEAGE_DATABASE_URL="postgres://iceage:iceage@postgres:5432/iceage" \
  docker compose -f docker-compose.quickstart.yml --profile ha up -d --build
```

Postgres is exposed on `127.0.0.1:15432` (`iceage` / `iceage`, database `iceage`).

---

## 6. Clean Up

Stop containers while keeping volumes:

```bash
docker compose -f docker-compose.quickstart.yml --profile ha down
```

Remove all containers and local demo volumes (`minio-data`, `catalog-a`, `catalog-b`, `postgres-data`, `iceage-data`):

```bash
docker compose -f docker-compose.quickstart.yml --profile ha down -v
```

---

## Next Steps

- Read [ARCHITECTURE.md](ARCHITECTURE.md) for the crate DAG, Puffin security invariants, RBAC, KMS/Vault signing, HA leader leases, and BYOC cloud readiness matrix.
- Copy [`iceage.example.yaml`](../iceage.example.yaml) to configure AWS S3, Azure ADLS Gen2, or GCP Cloud Storage routes.
- Explore [`plugins/dbt-iceage/README.md`](../plugins/dbt-iceage/README.md) to connect dbt projects or build custom `cli_jsonrpc` / `wasi` / `http` plugins.
