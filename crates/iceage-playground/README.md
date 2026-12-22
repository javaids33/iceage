# iceage-playground

IceAge's rules in a browser tab. This crate is an in-memory IceAge engine compiled to
WebAssembly, so a visitor can create tables, open data pull requests, approve, merge, revert and
backport to an LTS line with no server.

**What it is, and what it is not.** The playground is a faithful model of IceAge's *rules*. It
is not IceAge's *storage stack*:

- There are no Iceberg metadata files, no Parquet, no LakeSail and no object storage.
- Tables are rows held in memory, and SQL runs on [GlueSQL](https://github.com/gluesql/gluesql)
  instead of Spark.
- The pull-request, guardrail, signing, lineage and audit-chain decisions run the same Rust code
  the product runs (see [What is shared](#what-is-shared-with-the-product)).

To run the real thing: `docker compose -f docker-compose.quickstart.yml up`.

## Isolation: every visitor gets their own copy

This is a hard rule of the design.

- **One playground per tab.** All state lives in the visitor's browser tab, inside the
  WebAssembly instance's memory. A page may also keep a copy in that tab's `sessionStorage`.
  Nothing is written to shared storage, and nothing is sent to a server.
- **Nobody can change anyone else's playground.** Two visitors, or two tabs, never see each
  other's changes.
- **Reset and switch.** `POST /api/playground/reset` with `{"scenario": "acme"}` or
  `{"scenario": "starter"}` reseeds that tab only.
- **Share links fork.** `GET /api/playground/state` exports a JSON copy of the state.
  `POST /api/playground/state` (or `IceAgePlayground.fromState(json)`) loads a copy. A share link
  built from an export gives whoever opens it their own fork. There is no shared mutable session
  anywhere in the design.

## Scenarios

| id | Title | What is in it |
|---|---|---|
| `starter` | Starter: one table | The product's `POST /api/demo/seed-multibranch`, value for value. It has `raw.orders` and `mart.orders_revenue` v1, a `release_v1_0` tag and an `lts_v1` branch, plus the `v1-lts` compat view and `v2-current` channels with three consumers. PR #1 (v2 `avg_order_value`) is approved and READY. PR #2 is the quarantined hotfix, blocked by `not_null(revenue)`. |
| `acme` | Acme Corp | Six people, 13 tables from raw to exec, a CFO dashboard on an LTS line, six weeks of simulated history and twelve PRs. |

### Acme Corp

**People.** All fictional. The identity switcher lists these six; the roles are IceAge's own
(`Viewer < Engineer < Approver < Admin`):

| Subject | Role | Who |
|---|---|---|
| `alice` | Engineer | Alice Moreno, data engineer, Revenue team |
| `ken` | Engineer | Ken Adebayo, data engineer, Growth team |
| `mei` | Engineer | Mei Lindgren, analytics engineer |
| `bob` | Approver | Bob Okafor, analytics lead; reviews and owns the KPI and revenue tables |
| `dave` | Admin | Dave Lindqvist, platform engineer, on call |
| `carol` | Viewer | Carol Diaz, finance analyst; her CFO dashboard reads `finance-v1` |

**History.** `GET /api/playground/history` returns six weeks of simulated history as events
(`scheduled_build`, `pr_open`, `pr_update`, `pr_approve`, `pr_merge`, `merge_refused`,
`self_approval_refused`, `pr_closed`, `revert`, `hold_released`, `lts_cut`, `backport`, `tag`,
`external_write`), each with who, when, the tables it touched (code version, rows, snapshot),
check results and the recorded reason. Every event was produced while seeding by calling
`handle()` as that person, so RBAC, guardrails and the audit log decided each outcome. What the
visitor does afterwards is appended from the audit log with `live: true`. The playground UI draws
it as a tree (one lane per branch, time left to right). The story:

- Daily scheduled builds (`cron(0 6 * * ? *)`) rebuild every derived table on `main` from its own
  signed code. The scheduler skips a table that is on hold or whose latest snapshot has no code
  (an outside write), and says so in the event's notes.
- mei cuts the `kpi-v1` LTS channel (Iceberg branch `kpi_lts_v1`) for the board pack before
  `exec.kpi_daily` v2 adds `aov`. ken's concurrent v1.1 PR goes OUT_OF_DATE when mei's merges;
  update-branch rebuilds it on the new `main`, the diff now drops `aov`, and bob closes it with a
  reason. ken reopens it as v2.1.
- ken's ROAS fix fails `min_rows(1)`; bob's merge is refused and he closes it with a reason; ken
  fixes it in a new PR, which bob approves after update-branch. alice, not ken, backports the
  fix to `kpi_lts_v1` (data only, projected to the v1 columns).
- A Spark job from the Growth team writes `marketing.roas` on `main` directly. IceAge allows it
  and records it: the snapshot has no code (`UNMANAGED_WRITE`), and the next scheduled build
  leaves that table alone.
- bob's self-approval is refused (403, audited); dave approves instead.
- mei's LTV join change merges and is wrong; dave (on call) reverts `marts.customer_ltv` with a
  reason (data and code together, table held), and bob releases the hold the next day.
- alice cuts `lts_v1` for finance, then tags `fy2026_close`.

**Tables and lineage.** Every derived table is signed SQL with quality gates. It is rebuilt on
`main` by the daily schedule, after the raw loads. Raw orders, refunds and marketing spend
keep a rolling seven-day window, so the numbers below are today's.

| Table | Reads | Gates |
|---|---|---|
| `raw.orders` (30 rows; 2 are `status = 'test'`) | — | — |
| `raw.customers` (11 rows; Noah Kim loaded twice) | — | — |
| `raw.products` (6) | — | — |
| `raw.refunds` (4 full refunds) | — | — |
| `raw.marketing_spend` (21) | — | — |
| `staging.orders_clean` (paid only) | `raw.orders` | not_null(order_id), min_rows |
| `staging.customers_dedup` | `raw.customers` | not_null(customer_id), min_rows |
| `marts.orders_revenue` (daily gross, refunds, net) | `staging.orders_clean`, `raw.refunds` | not_null(net_revenue), min_rows |
| `marts.customer_ltv` | `staging.orders_clean`, `staging.customers_dedup` | not_null(customer_id), min_rows |
| `marts.product_margin` | `staging.orders_clean`, `raw.products` | not_null(margin), min_rows |
| `finance.monthly_revenue` | `staging.orders_clean`, `raw.refunds` | not_null(revenue), min_rows |
| `finance.monthly_revenue_v1_lts` (compat view, channel `finance-v1`) | `finance.monthly_revenue` | — |
| `marketing.roas` | `raw.marketing_spend`, `marts.orders_revenue` | not_null(roas), min_rows |
| `exec.kpi_daily` | `marts.orders_revenue`, `marketing.roas` | min_rows |

**Reconciliation.** The figures tie out, and the tests check this:

- Finance revenue equals the daily net revenue.
- Gross revenue equals paid orders.
- Net revenue equals gross revenue minus refunds.

**Release lines.** `finance.monthly_revenue` has:

- branch `lts_v1`, and tag `fy2026_close`;
- channel `finance-v1` (LTS, compat view, columns `month, region, orders, revenue`);
- channel `finance-current` (CURRENT, `main`);
- consumers `carol:cfo_dashboard` (ON_LTS), `tableau:board_pack` (DUAL_READING) and
  `dbt:fpna_forecast` (MIGRATED).

The tag is `fy2026_close` and not `fy2026-close` because IceAge validates ref names as
identifiers. The product would refuse the hyphen too.

**Guardrail.** `catalog:acme` sets:

- signed bundle and active signer required;
- gates must pass;
- schema changes need approval;
- one approval, from an independent approver;
- branches older than 168 hours are blocked.

**Pull requests open or merged today** (the earlier ones are in the history):

| # | Branch | Author | State | Why |
|---|---|---|---|---|
| 8 | `fix_margin_join` | alice | MERGED yesterday | v1.1.0 subtracts `SUM(p.unit_cost)` instead of `SUM(o.qty * p.unit_cost)`. It passes its gates but is wrong. |
| 9 | `feat_ltv_v2` | mei | READY | Adds `avg_order_value`; approved by bob. |
| 10 | `feat_finance_v2` | alice | AWAITING_REVIEW | Breaking: `revenue` becomes `gross_revenue`, `refunds`, `net_revenue`. Held by `schema_change_policy`; `check_weakening` also flags the removed `not_null(revenue)`. |
| 11 | `fix_refunds_by_day` | alice | CHECKS_FAILING | `SUM(o.amount) - SUM(r.amount)` is NULL on days with no refunds, so `not_null(net_revenue)` fails. |
| 12 | `chore_roas_gate` | bob | AWAITING_REVIEW | Removes `not_null(roas)`; flagged by `check_weakening`. |

Only gate types the product has are used: `not_null`, `min_rows`, `schema_change_policy`,
`check_weakening` and independent approval.

**Guided challenges.** `GET /api/playground/challenges` returns each challenge with:

- a checklist, evaluated from the tab's state (PR statuses, the audit log, table contents and
  what the visitor has opened);
- a hint;
- the "Show me" steps.

`POST /api/playground/challenges/{id}/show-me` runs those steps through `handle()`, so every rule
still applies.

| id | Challenge |
|---|---|
| `ltv` | Ship the LTV v2 without breaking finance |
| `nulls` | Find out why revenue has nulls and stop it shipping |
| `self-approve` | Try to approve your own PR |
| `rollback` | Roll back a bad change, data and code together |
| `blast` | See everything downstream of raw.refunds |

## API

```rust
let mut pg = iceage_playground::Playground::new("acme")?;
let res = pg.handle("POST", "/api/prs/2/merge", "", r#"{"subject":"bob"}"#);
// res.status == 200, res.body is the PR as `web/src/api/types.ts` describes it
```

From JavaScript (after `wasm-bindgen --target web`):

```js
import init, { IceAgePlayground } from "./iceage_playground.js";
await init();
const pg = new IceAgePlayground("acme"); // one per tab
const { status, body } = JSON.parse(pg.handle("GET", "/api/prs", "", JSON.stringify({ subject: "carol" })));
sessionStorage.setItem("iceage-playground", pg.exportState()); // this tab only
```

**Calling `handle()`**

- **Actor.** `actor` is `{"subject": "...", "role": "..."}`. A scenario identity always keeps its
  scenario role. Anyone else gets the role given, or Viewer by default.
- **Errors.** Errors use the server's codes and statuses: 401, 403, 404, 409, 422
  `GUARDRAIL_BLOCKED`, `GATE_FAILED` and so on.
- **Audit.** Refusals (401, 403, 409 and guardrail blocks) are written to the hash-chained audit
  log as `DENIED`, as `audit_refusal` does in the product.

### Routes

The paths and shapes are the same as `crates/iceage-server/src/routes.rs` and
`web/src/api/types.ts`.

| Method | Path |
|---|---|
| GET | `/api/healthz`, `/api/auth/me`, `/api/auth/config`, `/api/scheduler/status` |
| GET | `/api/catalogs`, `/api/catalogs/{cat}/tree`, `/api/catalogs/{cat}/tables/{fqn}` |
| POST | `/api/catalogs/{cat}/tables/{fqn}/checkin`, `.../reproduce`, `.../revert`, `.../hold`, `.../sql` |
| POST | `/api/catalogs/{cat}/tables/{fqn}/branches/{branch}/drop`, `.../fast-forward` |
| GET | `/api/catalogs/{cat}/lineage`, `/api/catalogs/{cat}/lineage/blast-radius/{fqn}` |
| GET, POST | `/api/prs`; GET `/api/prs/{id}` |
| POST | `/api/prs/{id}/approve`, `/merge`, `/close`, `/recheck`, `/update-branch` |
| GET, PUT, POST | `/api/guardrails` |
| GET | `/api/keys`, `/api/audit-events`, `/api/audit-events/verify` |
| POST | `/api/demo/seed-multibranch` |
| GET, POST | `/api/channels`; GET `/api/channels/{id}`, `/api/channels/{id}/consumers` |
| POST | `/api/channels/{id}/consumers`, `/consumers/{cid}/status`, `/heartbeat`, `/backport`, `/promote`, `/retire` |
| GET | `/api/alerts`, `/api/workflows`, `/api/workflow-runs`, `/api/hooks`, `/api/hook-executions`, `/api/webhooks`, `/api/migrations`, `/api/storage-routes`: always `[]` |
| GET | `/api/playground/about`, `/scenarios`, `/identities`, `/challenges`, `/state` |
| POST | `/api/playground/reset`, `/challenges/{id}/show-me`, `/state` |

Routes that need a real deployment answer **501** with this body:

```
{"error": "Not available in the playground. Run IceAge yourself: docker compose -f docker-compose.quickstart.yml up"}
```

That covers the integrations, plugins, gitops, git-repos, key management, auth, scheduler,
catalog admin, storage routes, workflows, hooks, webhooks, migrations, asset health and alerts
families. Any other unknown route answers 404.

## What is shared with the product

### Shared: the same Rust code, from `iceage-core`

The playground depends on `iceage-core` with `default-features = false`. That drops `reqwest`
and `zstd` (the `native` feature) and nothing else.

- `guardrails`:
  - `evaluate` and `resolve`, including scope precedence;
  - `compute_field_diff`, `detect_weakened_checks` and `is_review_pending`;
  - `guardrail_from_request` and `default_guardrail`.
  - This module was moved out of `iceage-cicd`, which now delegates to it.
- `pr_rules`:
  - `derive_status`, `check_self_approval` (the same refusal text), `unified_diff` and `Approval`.
  - Moved out of `iceage-cicd::pr`.
- `audit`: `seal_event` and `verify_chain`, the SHA-256 hash chain. Moved out of
  `iceage-storage::db`, which now uses it.
- `lineage`: `LineageGraph` and `blast_radius`. Moved out of `iceage-storage`, which re-exports it.
- `bundle`:
  - bundle hashing (SHA-256);
  - manifest parsing and validation.
- `keyring`:
  - Ed25519 `sign_bundle`, `verify_bundle` and `verify_signature_raw`;
  - key status.
- `rbac::Role`, `security::{validate_identifier, redact_secrets}` and `cron`.

### Ported: rewritten here, following the native code line by line

- PR orchestration from `iceage-cicd::pr`:
  - open, build-and-evaluate (including the EXCEPT ALL diff and control rebuild);
  - approve, merge, update-branch, OUT_OF_DATE detection and close.
- Release channels from `iceage-cicd::channels`: compat views, backport, promote, retire,
  consumers and heartbeats.
- The server's error-to-status mapping (`error.rs`) and `audit_refusal` (`routes.rs`).
- The DAG code status, branch roles and tier heuristic.
- The bundle layout of `build_inline_bundle`.
- The seed in `demo.rs`.

### Stand-ins: simplified, in memory

- **Tables.** A snapshot holds its rows directly. Refs, schemas and summaries mirror Iceberg's
  shape but are not Iceberg.
- **SQL.** SQL runs on GlueSQL 0.21. A few Spark-isms are rewritten first: `CAST(... AS DOUBLE)`,
  `ROUND(x, n)`, backtick identifiers, and `ns.table` names.
- **Signing keys.** They are deterministic demo keys whose private halves are effectively public.
  They are trusted nowhere outside the playground.
- **Identities.** They are picked from a list. There is no authentication.
- **Scheduler.** There is none. Cron schedules are recorded and shown but never fire.

## Known differences and gaps

- **Revert** requires a `reason`. In the product it is optional. Reverting a whole run
  (`run_id`) is refused, because there is no run history.
- **`POST /api/prs`** accepts `gates` and `schedule` as an extension. The native route builds
  bundles without gates.
- **Not available:**
  - workflows, hooks, after-merge rules and plugins;
  - A/B trials and git-sourced check-ins;
  - Python and other non-SQL runtimes;
  - `VERSION AS OF` time travel in ad-hoc SQL.
- **Ad-hoc SQL** is `SELECT`/`WITH` only, in GlueSQL's dialect.
- **Compat views** select their contract columns from the source's `main`, as in the product. So
  merging a breaking change that drops a contract column breaks the view. That is the risk the
  explicit schema approval exists for.
- **A gate the product lacks.** A cross-table reconciliation gate (for example, "finance revenue
  equals the daily net revenue") would suit Acme's story. The playground does not invent it.

## In the web UI (`/play/`)

`web/src/play/` plugs the engine into the real IceAge UI through the demo layer
(`web/src/demo/transport.ts`):

- **Transport.** `playground.ts` builds a `DemoConfig` whose transport calls
  `IceAgePlayground.handle()`.
- **Engine loading.** `engine.ts` loads the wasm lazily and keeps this tab's state in
  `sessionStorage`.
- **Chrome.** `PlayChrome.tsx` adds the banner, scenario picker, "Acting as" switcher, Reset and
  the challenges panel.

Build it after the wasm-bindgen `--target web` step above:

```sh
cd web && npm run build:play   # vite --mode play: base /play/, output ../site/play/
```

The `.wasm` is emitted content-hashed under `/play/assets/`. Compiling it needs
`'wasm-unsafe-eval'`, so `site/_headers` gives `/play/*` its own CSP. That block detaches the
`/*` policy first, so the two are never comma-joined. Every other path keeps the stricter policy.

## Rebuild the playground

`site/play/` is committed build output, as `site/demo/` is. After any change to this crate or to
`web/src/play/`, rebuild it from the repository root, in this order:

```sh
# 1. Compile the engine to WebAssembly (size-tuned profile). The remap flags keep your home
#    directory and checkout path out of the panic messages compiled into the .wasm, which is
#    published. Check afterwards: grep -a -c "$HOME" <the .wasm> should print 0.
RUSTFLAGS="--remap-path-prefix=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"workspace_root":"\([^"]*\)".*/\1/p')=/iceage \
--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo \
--remap-path-prefix=$(rustc --print sysroot)=/rustc" \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo build -p iceage-playground --target wasm32-unknown-unknown --profile wasm-release

# 2. Generate the browser bindings that web/ imports (crates/iceage-playground/pkg/web).
wasm-bindgen --target web --remove-name-section --remove-producers-section \
  --out-dir crates/iceage-playground/pkg/web \
  target/wasm32-unknown-unknown/wasm-release/iceage_playground.wasm

# 3. Build the /play/ flavour of the web UI into site/play/.
cd web && npm run build:play
```

On Windows under Git Bash, pass the three remap prefixes as Windows paths (for example
`$(cygpath -w "$(pwd)")` and `$(cygpath -w "$HOME/.cargo")`): rustc records `C:\...` paths, so
Unix-style prefixes match nothing and the `.wasm` keeps your home directory. Run the grep check.

Step 2 needs `wasm-bindgen-cli` at the same version as the `wasm-bindgen` crate in `Cargo.lock`
(0.2.130): `cargo install wasm-bindgen-cli --version 0.2.130 --locked`. Then commit `site/play/`.

## Build and test

```sh
cargo test -p iceage-playground          # native: unit tests plus tests/flow.rs and tests/history.rs
cargo clippy -p iceage-playground --all-targets

# WebAssembly (needs the wasm32-unknown-unknown target and wasm-bindgen-cli 0.2.130,
# the version in Cargo.lock)
cargo build -p iceage-playground --target wasm32-unknown-unknown --profile wasm-release
wasm-bindgen --target web    --remove-name-section --remove-producers-section \
  --out-dir crates/iceage-playground/pkg/web  target/wasm32-unknown-unknown/wasm-release/iceage_playground.wasm
wasm-bindgen --target nodejs --remove-name-section --remove-producers-section \
  --out-dir crates/iceage-playground/pkg/node target/wasm32-unknown-unknown/wasm-release/iceage_playground.wasm
node crates/iceage-playground/smoke/smoke.cjs crates/iceage-playground/pkg/node
```

`wasm-release` is a workspace profile: `release` plus `opt-level = "s"`, LTO, one codegen unit
and `panic = "abort"`. Native builds are unaffected.

These sizes were measured on 2026-12-21 with rustc 1.98.1 and wasm-bindgen 0.2.130, for
`iceage_playground_bg.wasm`:

| Build | Raw | gzip -9 | brotli -q 11 |
|---|---|---|---|
| `--profile wasm-release`, name sections removed | 5.12 MB | 1.58 MB | 1.10 MB |
| `--release` (default profile), plain `wasm-bindgen` | 10.4 MB | 2.41 MB | 1.50 MB |

The Node smoke test runs end to end in about 2.5–3.5 s. Most of that is seeding Acme's six weeks
of history (about 1–1.3 s per seed on the machine above; the starter scenario takes about
0.15 s). An Acme state export is about 1.1 MB. In that time it:

- seeds both scenarios and reads the history;
- opens, refuses, approves and merges a PR;
- runs all five Acme "Show me" walkthroughs;
- forks a state export.
