# `dbt-iceage` & IceAge Plugin Extension Guide

`dbt-iceage` is the official starter plugin for **IceAge** (`iceage`), demonstrating how external data-engineering tools integrate into IceAge's CI/CD workflows, quality gates, lifecycle hooks, and Data Pull Requests.

Out of the box, `dbt-iceage` compiles `sample_project/` (`dbt_project.yml`, `models/*.sql`, `models/schema.yml`), resolves `{{ source(...) }}` and `{{ ref(...) }}` dependencies into a topological DAG, translates dbt schema tests (`not_null`, `unique`, `accepted_values`) into IceAge manifest quality gates, and emits `manifest_patch` + `bundle_files` ready for an IceAge Data PR. When `use_dbt_cli: true` is passed and `dbt` is installed in `PATH`, it optionally delegates to the `dbt` CLI.

---

## 1. Plugin Discovery

At startup (or via `iceage plugins discover` / `POST /api/plugins/discover`), IceAge scans:

1. `./plugins/*/iceage-plugin.yaml` (or `.json`) relative to the working directory
2. `$ICEAGE_PLUGINS_DIR/*/iceage-plugin.yaml` (in Docker: `/app/plugins`)
3. Previously registered entries in `.iceage/state.db` (`plugins` table)

---

## 2. Plugin Manifest (`iceage-plugin.yaml`)

```yaml
id: dbt-iceage
name: dbt Adapter for IceAge
version: 0.1.0
description: Run dbt models and schema tests and register compiled SQL, lineage, and gates into IceAge Data PRs
kind: cli_jsonrpc          # cli_jsonrpc | wasi | http
entrypoint: ./run.py       # relative executable path, .wasm file, or http(s):// URL
capabilities:
  - workflow_action        # usable in workflows as `uses: plugin/<id>/<action>`
  - quality_check          # usable as a custom gate or pre-merge check
  - table_transform        # generates manifest_patch / compiled SQL / table alterations
actions:
  - name: compile_and_test
    description: Compile dbt project models and evaluate dbt schema tests
    inputs_schema:
      project_dir: string
      target_profile: string
      select: string
      use_dbt_cli: boolean
  - name: run_model_pr
    description: Package compiled dbt model SQL into an IceAge manifest_patch & bundle
    inputs_schema:
      project_dir: string
      select: string
      target_table: string
      schedule: string
      use_dbt_cli: boolean
  - name: health_check
    description: Verify plugin runtime and project readability
    inputs_schema:
      project_dir: string
```

---

## 3. Extension Protocols (`cli_jsonrpc`, `wasi`, `http`)

IceAge supports three plugin transport kinds:

### A. `cli_jsonrpc` (Subprocess JSON-RPC 2.0 over stdio)

IceAge spawns `<entrypoint>` (resolved safely inside the plugin directory, passing `--iceage-plugin`), writes **one single-line JSON-RPC 2.0 request** to `stdin`, and reads **one single-line JSON-RPC 2.0 response** from `stdout` (default timeout: 60s).

**Request (`stdin`):**
```json
{
  "jsonrpc": "2.0",
  "id": "1",
  "method": "execute_action",
  "params": {
    "action": "compile_and_test",
    "inputs": {
      "project_dir": "sample_project",
      "select": "mart_orders_summary",
      "use_dbt_cli": false
    },
    "context": {
      "catalog_uri": "http://127.0.0.1:18181",
      "table": "mart.orders_summary"
    }
  }
}
```

**Response (`stdout`):**
```json
{
  "jsonrpc": "2.0",
  "id": "1",
  "result": {
    "status": "passed",
    "logs": [
      "Compiled 1 dbt model(s) in topological order: mart_orders_summary",
      "Evaluated 6 check(s): 6/6 passed"
    ],
    "artifacts": {
      "sql": "SELECT ...",
      "compiled_sql": "SELECT ...",
      "iceage_sql": "SELECT ... FROM {{stg_orders}} ...",
      "manifest_patch": {
        "name": "iceage_demo_analytics",
        "version": "0.1.0",
        "kind": "sql",
        "target": "mart.orders_summary",
        "inputs": { "stg_orders": "mart.stg_orders" },
        "gates": [
          { "check": "min_rows", "value": 1 },
          { "check": "not_null", "column": "order_date" },
          { "check": "sql_assert", "sql": "SELECT COUNT(*) = 0 AS ok FROM {{table}} WHERE `status` NOT IN ('paid', 'shipped')" }
        ]
      }
    },
    "checks": [
      {
        "name": "dbt_not_null:mart_orders_summary.order_date",
        "ok": true,
        "detail": "Column 'order_date' verified in SELECT projection; registered IceAge not_null gate"
      }
    ]
  }
}
```

**Contract rules for `cli_jsonrpc`:**
- Output **must** be a single valid JSON line on `stdout` (write any debug diagnostics to `stderr` or include them in `result.logs`).
- Return JSON-RPC `error: { "code": -32xxx, "message": "..." }` for invalid requests/unknown actions, or `result.status: "failed"` when checks fail.
- Never log or echo host credentials, API keys, or connection secrets; IceAge scrubs sensitive tokens from logs automatically.

### B. `wasi` (Sandboxed WebAssembly Component/Module)

- `kind: wasi`, `entrypoint: ./plugin.wasm`.
- Executed inside IceAge's `wasmtime` WASI sandbox with:
  - **Zero network access** and **no host environment variables**.
  - **Read-only** preopened `/in` directory containing `request.json` (same JSON-RPC `execute_action` payload) and optional read-only Arrow input files.
  - Fuel cap and `512 MiB` memory limit.
  - Writes the single-line JSON-RPC 2.0 response to `stdout`.

### C. `http` (Remote Webhook / Microservice Plugin)

- `kind: http`, `entrypoint: https://plugins.internal.example/dbt-iceage`.
- IceAge sends `POST <entrypoint>` with `Content-Type: application/json` and the JSON-RPC 2.0 `execute_action` body (plus optional `X-IceAge-Signature-256` HMAC header if configured).
- The service responds with HTTP `200 OK` and the JSON-RPC 2.0 `result` object.

---

## 4. Testing `dbt-iceage` Locally

Run directly from the command line:

```bash
echo '{"jsonrpc":"2.0","id":"1","method":"execute_action","params":{"action":"compile_and_test","inputs":{},"context":{"catalog_uri":"http://127.0.0.1:18181","table":"mart.orders_summary"}}}' \
  | python3 iceage/plugins/dbt-iceage/run.py --iceage-plugin
```

Or via the `iceage` CLI / REST API:

```bash
iceage plugins discover
iceage plugins list
iceage plugins run dbt-iceage compile_and_test --input project_dir=sample_project
iceage plugins run dbt-iceage run_model_pr --input schedule="0 * * * *"
```

---

## 5. Using Plugins in Workflows, Quality Gates & Hooks

### In a CI/CD Workflow (`.iceage/workflows/dbt-ci.yaml`)

```yaml
name: dbt IceAge CI
on:
  pull_request: {}
  manual: {}
jobs:
  dbt_checks:
    steps:
      - name: Compile dbt Models & Schema Tests
        uses: plugin/dbt-iceage/compile_and_test
        with:
          project_dir: plugins/dbt-iceage/sample_project
          use_dbt_cli: false
      - name: Evaluate Guardrails
        uses: iceage/evaluate-guardrails@v1
```

### As a Lifecycle Hook

Register a `plugin` hook at `pre-build` or `pre-merge`:

```bash
iceage hooks add \
  --name dbt-schema-check \
  --point pre-merge \
  --kind plugin \
  --ref dbt-iceage/compile_and_test \
  --critical
```

---

## 6. Building Your Own Plugin

Copy `plugins/dbt-iceage/` as a template:

1. Create `plugins/<your-plugin>/iceage-plugin.yaml` with a unique `id`, `kind`, `entrypoint`, `capabilities`, and `actions`.
2. Implement `execute_action` handling `action`, `inputs`, and `context`, returning `{ status, logs, artifacts, checks }`.
3. For `table_transform` plugins, emit `artifacts.sql` and `artifacts.manifest_patch` (with `kind`, `target`, `inputs`, and `gates`) so IceAge can package, Ed25519-sign, and open a Data PR automatically.
4. For `quality_check` plugins, emit structured `checks: [{ name, ok, detail }]` and set `status: "failed"` whenever any critical check has `ok: false`.
5. Run `iceage plugins discover` and verify with `iceage plugins run <your-plugin> <action>`.
