# IceAge Quickstart (v0.1)

Stand up a complete, self-contained **IceAge** stack locally — MinIO object storage (`s3://warehouse/`, `s3://othersite/`, `s3://jobs/`), two independent Apache Iceberg REST catalogs (`site-a` and `site-b`), a LakeSail Spark Connect compute server, and the single-binary IceAge server with its embedded React Web UI — in one command, with zero external networks or cloud accounts required.

---

## 1. Launch the Standalone Stack

Prerequisites: **Docker** with Compose v2 (`docker compose version`).

```bash
docker compose -f docker-compose.quickstart.yml up -d --build
```

The first build compiles the Rust binary and the web UI inside Docker and takes several minutes.
To skip it, leave out `--build`: Compose then uses the published
`ghcr.io/javaids33/iceage:${ICEAGE_VERSION:-latest}` image, pulling it if it is not already on your
machine (set `ICEAGE_VERSION=0.1.3` to pin a release), and only builds the small LakeSail image.
The published image is v0.1.3; `--build` gives you `main`. Run 0.1.2 or later: it fixes the role and audit gaps
described in the security notice on the
[v0.1.1 release](https://github.com/javaids33/iceage/releases/tag/v0.1.1).

> **Dev mode, local only.** The stack runs IceAge with `ICEAGE_AUTH_MODE=dev_header`: no login, and
> anyone who can reach port 18095 can act as any user. IceAge refuses to start that way on a
> non-loopback address unless `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` is set; the compose file sets it
> because the container listens on `0.0.0.0`, and publishes every port on `127.0.0.1` only. Python,
> Node and Bash transforms run in `dev_fallback` mode (no container sandbox) unless you mount the
> Docker socket; IceAge allows that mode only because the compose file sets
> `ICEAGE_POLYGLOT_SANDBOX=dev_fallback`. See the README's Security Model before exposing anything.
> From 0.1.3, dev mode also refuses a request whose `Host` is not loopback or an IP address (a guard
> against DNS rebinding): open `http://127.0.0.1:18095` or `http://localhost:18095`. To reach it
> through another name (a tunnel, `host.docker.internal`, a proxy), list that name in
> `ICEAGE_DEV_ALLOWED_HOSTS`, or better, switch to `ICEAGE_AUTH_MODE=enforced` with a token.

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

Populate `site-a` with Iceberg tables that carry their signed code, several Iceberg branches, an approved data pull request, and a hotfix PR whose quality gate fails. The seed first removes the previous demo (its PRs, channels, view and tables), so running it again resets the demo to the same state:

```bash
docker compose -f docker-compose.quickstart.yml exec iceage \
  iceage demo seed-multibranch
```

If you built the `iceage` binary locally instead of using Docker, run it directly against the running stack:

```bash
iceage --api-url http://127.0.0.1:18095 demo seed-multibranch
```

Open **http://127.0.0.1:18095** to explore:
- **Code & Tables** — Inspect schemas, embedded Ed25519-signed Puffin code bundles (blob type `rustlake-table-code-v1`, a legacy wire name, kept for compatibility), and active schedules across `site-a` and `site-b`.
- **Commits** — Inspect the Iceberg snapshot history and revert a table (you are asked to confirm and give a reason, which goes into the audit log).
- **Branches** — See the seeded branches and tags (`main`, `lts_v1`, `release_v1_0` and the two PR branches) and the snapshots they point to.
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
    feat(["feat_v2_enrichment · PR #1 Ready"]) -.-> v2
    hot(["hotfix_bad_nulls · PR #2 Checks failing"]) -.-> bad
```

- **`main`**: what plain queries read. Protected by the `table:mart.orders_revenue` guardrail:
  signed bundle, passing gates, schema changes need approval, and the author cannot self-approve.
- **`release_v1_0`** (tag) and **`lts_v1`** (branch): the v1 release. They stay on the v1 snapshot after
  v2 merges.
- **`feat_v2_enrichment`**: PR #1, approved by `release-reviewer` (not its author) and *Ready*. Merging
  it fast-forwards `main` to the v2 snapshot and makes the v2 schema current.
- **`hotfix_bad_nulls`**: PR #2, *Checks failing*. Its `not_null(revenue)` gate failed on the branch, so
  merge is refused and `main` never sees the bad rows. Its schema diff is empty: snapshots keep the
  schema they were written with, so the wider feature branch does not leak into it.

The table's cron (`*/10` minutes) re-runs v1 on `main`. When the output is unchanged it commits
nothing (the server log shows `unchanged=["mart.orders_revenue"]`), so PR #1 stays mergeable. If
`raw.orders` changes, the next run commits a new `main` snapshot and the open PRs show *Out of date*
until you press *Update branch*.

For the full walk-through (review, merge, LTS backport, GitOps restore, audit) with the real refs at
each step, see [BRANCHES_AND_RELEASES.md](BRANCHES_AND_RELEASES.md).

---

## 3. LTS Release Channels

IceAge decouples **table evolution** from **consumer upgrade schedules** using named **Release Channels** mapped to Iceberg branches/tags and dual-version compatibility views:

| Channel | Pinned Iceberg Ref | Audience | Upgrade Policy |
| --- | --- | --- | --- |
| **`v1-lts`** | `lts_v1` | Legacy BI dashboards, regulated finance reports | Frozen `v1` schema; security/bug fixes only; tracked sunset date |
| **`v2-current`** | `main` | Standard production analytics & downstream pipelines | Default stable channel; receives approved Data PR merges |
| `canary` (optional, not seeded) | a feature branch | Early readers who opt in | A label only: create with `iceage channels create --tier CANARY`; IceAge does not route or split traffic |

### Typical Consumer Workflow

1. **Pin consumers to a channel rather than an unversioned table path:**
   - Query `lts_v1` (`v1-lts` compatibility view or branch ref) for legacy jobs requiring zero schema drift.
   - Query `main` (`v2-current`) for standard workloads.
   - Query a feature branch (for example `VERSION AS OF 'feat_v2_enrichment'`) for shadow validation.
2. **Register who reads v1 before retiring it.** IceAge does not discover readers by itself. Add
   them on the channel (UI or `POST /api/channels/{id}/consumers`), send heartbeats
   (`iceage channels heartbeat`), or have a job name
   itself with the `X-IceAge-Consumer` header on its queries. Ad-hoc SQL preview queries are not
   recorded. `retire` refuses while a registered reader is still on the channel.
   - Register compatibility-view or dual-table migrations (`iceage migrate create --name orders-v1-to-v2 --v1 analytics.orders_v1 --v2 analytics.orders_v2 --mode compat_view --sunset 2027-03-01`).
   - Sunset policies (`WARN_ONLY`, `BLOCK_NEW_CONSUMERS`, `HARD_BLOCK`) warn, refuse new registrations,
     or refuse heartbeats after the sunset date. None of them stops a query engine from reading the table.
3. **Promote or roll back:**
   - Merge a Data PR (`iceage pr merge <id>`) to advance `v2-current` (`main`).
   - If a `critical: true` post-merge check fails, IceAge reverts each target table to its pre-merge snapshot (one commit per table, not atomic across tables), sets `table-code.hold=true` to pause scheduled runs, and dispatches an HMAC-signed webhook alert. If another writer moved `main` after the merge, the rollback is refused (the newer commit is kept), audited, and the alert says so; the table is still put on hold.
   - Manually roll back both data rows and attached Puffin code in one command:
     ```bash
     iceage revert <table_fqn> --snapshot <snapshot_id>
     iceage revert <table_fqn> --dry-run   # which snapshot a revert without --snapshot restores, and why
     iceage revert <table_fqn>             # prints that, then reverts
     ```
     Without `--snapshot`, IceAge restores `main` as it was just before the newest merged IceAge PR in
     `main`'s history (the PR's recorded base), which also undoes scheduled runs of that PR's code on top.
     With no merged PR in the history, it goes back one IceAge-written snapshot. If that would discard
     snapshots another engine committed, it lists them and refuses; name a `--snapshot` or pass
     `--force`. `--dry-run` changes nothing (with `--api-url` it calls the read-only `revert-plan` route).
   - **A revert pauses the table's schedule.** By default it sets `table-code.hold=true`, so cron and
     input-triggered runs stop (the scheduler lists the table under `skipped_held`) until you clear it:
     `POST /api/catalogs/<catalog>/tables/<table>/hold` with `{"hold": false}`, or the Hold toggle on the
     table page. Pass `--no-hold` to revert without pausing. A revert refuses (HTTP 409) if `main` moved
     after it was planned.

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

## 5. Optional: PostgreSQL connection probe (not HA)

`docker-compose.quickstart.yml` runs IceAge with its embedded SQLite store (`/var/lib/iceage/.iceage/state.db`). v0.1 keeps **all** state in SQLite, including the scheduler lease, so run exactly one IceAge replica. The `ha` profile only starts PostgreSQL so you can check that `ICEAGE_DATABASE_URL` parses and connects; nothing is stored there yet:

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

- Read [ARCHITECTURE.md](ARCHITECTURE.md) for the crate DAG, Puffin security invariants, RBAC, KMS/Vault signing, leader leases, and the cloud readiness matrix.
- [`iceage.example.yaml`](../iceage.example.yaml) has AWS S3, Azure ADLS Gen2 and GCP Cloud Storage route examples. None of them has been run against a real cloud account yet.
- Explore [`plugins/dbt-iceage/README.md`](../plugins/dbt-iceage/README.md) to connect dbt projects or build custom `cli_jsonrpc` / `wasi` / `http` plugins.
