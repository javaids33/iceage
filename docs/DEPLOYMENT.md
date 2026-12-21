# Deploying IceAge

This page covers two things:

1. What an on-premises install of IceAge v0.1 looks like today, and what each connection is for.
2. Whether IceAge can run serverless, and what that would take. **That part is design only.**
   Nothing in it is built or measured unless it says so.

## On-premises today (v0.1)

IceAge runs as one container, or one binary, next to the Apache Iceberg™ catalog and object store
you already run. It does not sit in the read path: your engines keep reading the catalog directly.

```mermaid
flowchart LR
  subgraph people["People and tools"]
    browser["Browser<br/>(web UI)"]
    cli["iceage CLI<br/>and scripts"]
  end

  subgraph dc["Your network"]
    tls["Reverse proxy<br/>(TLS, SSO in front)"]

    subgraph iceage["IceAge container (single instance)"]
      api["API + web UI<br/>:18095"]
      sched["Scheduler<br/>(cron; auto-backports only with ICEAGE_AUTO_BACKPORT=1)"]
      rules["PR rules, guardrails,<br/>audit chain, lineage"]
      wasm["Wasmtime sandbox<br/>(WASI transforms, plugins)"]
      state[("state.db (SQLite)<br/>PRs, audit, keyring,<br/>catalog settings")]
      disk[("Local volume<br/>signing keys, plugins,<br/>git cache, bundles")]
    end

    sail["LakeSail, optional<br/>(Spark Connect)<br/>runs SQL transforms"]
    docker["Docker daemon<br/>(optional container sandbox<br/>for Python, Node, Bash)"]
    catalog["Iceberg REST catalog<br/>(Apache REST, Polaris, Gravitino,<br/>Nessie, …)"]
    store[("Object storage<br/>MinIO / S3-compatible")]
    git["Git server<br/>(GitHub Enterprise, GitLab, Gitea)"]
    sources["Sources<br/>Postgres, MySQL,<br/>HTTP APIs, files"]
    hooks["Webhooks<br/>Slack, PagerDuty, …"]

    subgraph engines["Your engines (unchanged)"]
      spark["Spark / Trino / Flink"]
      pyi["PyIceberg, notebooks,<br/>BI tools"]
    end
  end

  browser --> tls --> api
  cli --> tls
  api --- rules
  api --- state
  sched --- state
  rules --> catalog
  sched --> sail
  api --> sail
  sail --> catalog
  sail --> store
  api --> store
  wasm --- disk
  api -. optional .-> docker
  api --> git
  sched --> sources
  api --> hooks
  catalog --> store
  spark --> catalog
  pyi --> catalog
```

### What each connection is for

| From | To | Why | Status |
|---|---|---|---|
| IceAge | Iceberg REST catalog | Read history, create PR branches, fast-forward `main` on merge, revert, tag | Tested with the Apache Iceberg REST fixture and Cloudflare Basin Catalog |
| IceAge | LakeSail (Spark Connect) | Run SQL builds and quality gates on the PR branch | Tested with LakeSail 0.8.0 |
| LakeSail | Object storage | Write Parquet data files and Iceberg metadata | Tested with MinIO |
| IceAge | Git server | Package a transform from a commit and record its provenance | Tested with a local repository; HTTPS remotes are accepted but were not part of a measured run |
| IceAge | Sources | Built-in connectors load data and trigger downstream runs | Object storage, PostgreSQL, MySQL, HTTP API |
| IceAge | Webhooks | Alerts and plugin notifications | Signed webhooks |
| IceAge | Docker daemon | Container sandbox for Python, Node and Bash transforms | Optional; the quickstart runs scripts directly (`dev_fallback`) |
| Your engines | Iceberg REST catalog | Read tables as before; IceAge is not in the read path | Tested readers: PyIceberg 0.12.0 and Spark Connect via LakeSail 0.8.0 |

### Hardening an on-prem install

- **Run with `ICEAGE_AUTH_MODE=enforced`** and API tokens. The default `dev_header` mode trusts
  any caller and is refused on non-loopback addresses unless `ICEAGE_ALLOW_INSECURE_DEV_AUTH` is
  set.
- **Terminate TLS in a reverse proxy.** IceAge does not serve TLS itself. Put SSO in front of the
  proxy if you need it; IceAge does not verify OIDC tokens yet.
- **Protect `state.db` and back it up.** It holds catalog and route secrets in plain text.
- **Export the audit chain** (`GET /api/audit-events`) and keep its head hash outside IceAge if you
  need evidence that someone with database access cannot rewrite.
- **Run one instance.** v0.1 keeps all state, including the scheduler lease, in SQLite.
- **Air-gapped sites** can use the container image `ghcr.io/javaids33/iceage` or a release binary.
  Plugins are discovered from a local directory. Installing from a mirrored release or a local
  `git+file://` repo, pinned by digest, is in draft PR #2.

## Can IceAge run serverless?

**Short answer:** the control plane can, after three changes. SQL builds will still need a Spark
Connect engine (a container that starts on demand, or a managed Spark), because Spark-style SQL does
not fit in a function. WebAssembly and Python/Node/Bash transforms do not need an engine; see
[EXECUTION.md](EXECUTION.md).

**What is already proven:**
- The review rules (PR rules, guardrails, approvals, signing checks, audit chain, lineage) compile
  to WebAssembly and run in a browser. The playground at `/play/` is that code.
- IceAge's REST client ran PRs, row diffs, merge, revert and Puffin read-back against Cloudflare
  Basin Catalog, a managed and serverless Iceberg catalog, without Sail
  (see [ADOPTING.md](ADOPTING.md)).

### What holds IceAge to one long-running server today

| Today | Why it blocks serverless | Serverless replacement |
|---|---|---|
| `state.db` on a local disk | Functions and scale-to-zero containers have no lasting disk | A hosted database. Because the state is SQLite, a SQLite-compatible service (Cloudflare D1, Turso/libSQL) is the shortest port; Postgres is already planned for multi-replica HA |
| Scheduler loop inside the process | Nothing runs between requests | A platform cron (Cloudflare Cron Triggers, EventBridge Scheduler, Cloud Scheduler) calling a "tick" endpoint. `iceage-core` already converts cron expressions to EventBridge syntax |
| LakeSail as a long-running Spark Connect server (only for SQL transforms) | Too heavy for a function | Start a Spark Connect engine in a container per SQL build (Cloudflare Containers, Cloud Run Jobs, ECS Fargate tasks), or point at a managed Spark. Without an engine, IceAge commits through the REST API itself |
| Plugins, git cache and bundles on a local volume | No lasting disk | Object storage (R2 / S3), addressed by digest, as plugins already are |
| Signing keys as files on the local volume (or `ICEAGE_SIGNING_KEY`) | No lasting disk | A secrets store, or Vault Transit, which IceAge can already sign through (`VaultTransitSigner`) |
| Merge serialized by one process | Several function instances can race | Every merge is one catalog commit with an `assert-ref-snapshot-id` requirement (fixed after 0.1.1; before that, with Sail configured, IceAge checked `main` and then moved it in two steps), so the catalog rejects a stale merge. A lock per table (a Durable Object, or a database row) keeps the UI consistent |
| `git` and `docker` CLIs on the host; AWS credentials only from static keys | Functions have neither; IRSA, ECS task roles and Lambda roles are not read today | Fetch code with a git library or from object storage; run jobs through an executor backend; read the platform credential chain (see [EXECUTION.md](EXECUTION.md)) |

### Three ways to get there (ideas, not built)

1. **Scale-to-zero container.** Run the current image on Cloud Run, Azure Container Apps,
   ECS Fargate or Cloudflare Containers with one instance at most, state in a SQLite-compatible
   hosted database, and a platform cron calling the tick endpoint. This needs the smallest change:
   a pluggable state backend and the tick endpoint.
2. **Serverless control plane, container builds.** API, PRs, merges, gates and the audit chain run
   as functions. Builds run as on-demand container jobs, queued.
3. **All on Cloudflare.** UI on Workers Static Assets; rules core on Workers (the same WebAssembly
   as the playground); state in D1; tables in R2 with Basin Catalog (already tested); Sail in
   Containers; Cron Triggers for schedules; Queues for runs; a Durable Object per table to
   serialize merges.

```mermaid
flowchart LR
  user["Browser / CLI"] --> worker["Worker<br/>API + UI<br/>(iceage-core in WASM)"]
  worker --> d1[("D1<br/>PRs, audit, keyring refs")]
  worker --> dobj["Durable Object<br/>per table<br/>(merge lock)"]
  worker --> basin["Basin Catalog<br/>(Iceberg REST)"]
  basin --> r2[("R2<br/>table data")]
  cron["Cron Triggers"] --> worker
  worker --> q["Queue<br/>build requests"]
  q --> box["Container<br/>LakeSail build<br/>(on demand)"]
  box --> basin
  box --> r2
  readers["Your engines"] --> basin
```

**Recommended order:**
1. Make the state backend pluggable. This is also the step multi-replica HA needs.
2. Add a run-once scheduler tick.
3. Move on-disk artifacts to object storage.

After those three, option 1 works on any scale-to-zero container platform. Options 2 and 3 can
reuse the same core.

**Open questions to measure before promising anything:**
- Cold-start time of the image, and of a Sail container.
- How large and how fast D1 or libSQL is for the audit and PR tables.
- Whether Sail 0.8.0's branch-write failure on Basin is fixed in the next Sail release. lakehq/sail#3374
  is merged and ships after 0.8.0.
