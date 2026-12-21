# IceAge plugins

A plugin adds a check, a notification or an action to IceAge without changing IceAge. Each
plugin lives in its author's own repository and is released by tagging it there. An IceAge
operator installs a tagged release, IceAge pins it by content digest, and the plugin runs at
the hook points it asked for and the operator approved.

This page is the contract for plugin authors and the reference for operators. For a recorded
run, see [PLUGINS_DEMO.md](PLUGINS_DEMO.md).

- [Quick start](#quick-start)
- [Kinds](#kinds)
- [Manifest (`api_version: 1`)](#manifest-api_version-1)
- [Protocol: JSON-RPC over stdin/stdout, WASI and HTTP](#protocol)
- [Webhook plugins (no code)](#webhook-plugins-no-code)
- [Data inputs](#data-inputs)
- [Hook points and context](#hook-points-and-context)
- [Permissions, and what each kind enforces](#permissions-and-what-each-kind-enforces)
- [Sources, pinning and signatures](#sources-pinning-and-signatures)
- [Updates, removal, GitOps and audit](#updates-removal-gitops-and-audit)
- [Writing a plugin](#writing-a-plugin)
- [Registry](#registry)
- [OpenLineage facet](#openlineage-facet)
- [Plugins worth building next](#plugins-worth-building-next)

## Quick start

```bash
# Look at what a plugin asks for. Nothing is installed without --approve.
iceage plugins install github:acme/no-negative-revenue@v0.1.0
iceage plugins install github:acme/no-negative-revenue@v0.1.0 --approve

# Run it as a pre-merge gate on every Data PR.
iceage hooks add --name revenue-gate --point pre-merge --kind plugin \
  --command 'plugin/no-negative-revenue/check {"column":"revenue","max_change_pct":50}'

iceage plugins list                         # shows source, tag, digest, signed or not
iceage plugins update no-negative-revenue   # lists newer tags; changes nothing
iceage plugins update no-negative-revenue --to v0.2.0 --yes
iceage plugins remove no-negative-revenue   # refuses while hooks use it
```

The same operations are on the REST API: `POST /api/plugins/install`,
`GET|POST /api/plugins/{id}/updates`, `DELETE /api/plugins/{id}` and `GET /api/plugins/registry`.
Installing, updating, removing and enabling need the Admin role. Running an action needs Engineer.

## Kinds

| Kind | What runs | Good for | Isolation |
|---|---|---|---|
| `wasi` | A `.wasm` module (WASI preview 1) inside IceAge's Wasmtime | Data checks and transforms that only need the rows IceAge hands them | Sandboxed: no network, no host files except read-only inputs, fuel and memory limits |
| `http` | A service you run, called over HTTP: JSON-RPC, or a webhook body declared in the manifest | Notifications, catalogs, anything that already has an HTTP API | Only the hosts the manifest declares; redirects are not followed |
| `cli_jsonrpc` | A local process (`python3 run.py`, a binary) | Tools that must run locally, such as dbt | **Not sandboxed** unless the operator sets `ICEAGE_PLUGIN_SANDBOX=docker` |

Prefer `wasi` for checks and `http` (webhook) for notifications. Both need nothing installed on
the IceAge host, and IceAge can enforce what they declare.

## Manifest (`api_version: 1`)

`iceage-plugin.yaml` (or `.yml`, or `iceage-plugin.json`) at the root of the plugin directory:

```yaml
api_version: 1                 # required for install; manifests without it load only from the local plugins dir
id: no-negative-revenue        # 1-64 chars: a-z 0-9 - _ .
name: No Negative Revenue
version: 0.1.0                 # MAJOR.MINOR.PATCH; release tags are v<version>
description: Blocks a Data PR whose branch has negative revenue
kind: wasi                     # wasi | http | cli_jsonrpc
entrypoint: ./plugin.wasm      # wasi: .wasm file; http: URL or "${secret:NAME}"; cli_jsonrpc: command line
license: Apache-2.0
homepage: https://example.com/no-negative-revenue
capabilities: [quality_check]  # quality_check | workflow_action | table_transform | ...
publisher:                     # optional; when key is set every release must be signed by it
  name: Acme Data Team
  key: c41eac885dfd77a4f261116b3406aea4fc458a01a51a89387b8ea52e9429c993
permissions:
  network: []                  # hosts the plugin may reach (http and docker-sandboxed cli only)
  secrets: []                  # names IceAge resolves from ICEAGE_SECRET_<NAME>
  hooks: [pre-merge, pre-build]
  filesystem: read_only_inputs # none | read_only_inputs (wasi)
data:                          # optional read-only queries IceAge runs on Sail before each hook call
  - name: rows
    sql: "SELECT * FROM {{table}}"
    limit: 100000
actions:
  - name: check
    description: Fail on negative values in `column`
    inputs_schema: { column: string, max_change_pct: number }
  - name: health_check         # required
    description: Module loads and answers
    inputs_schema: {}
```

`iceage plugins install` and `iceage plugins test` refuse a manifest that breaks any of these
rules:

- `api_version` is 1, the id and version have the shapes above, and actions are unique.
- There is a `health_check` action.
- Every `permissions.hooks` entry is a real hook point, and every secret name is UPPER_SNAKE_CASE.
- Network entries are `host`, `host:port`, `*.domain` or `secret:NAME`, and a `secret:NAME` entry
  also appears under `secrets`.
- A `wasi` plugin declares no network and has a `.wasm` entrypoint.
- An `http` plugin declares at least one host, and a literal entrypoint URL's host is among them.
- Every `${secret:NAME}` used in an `http` template is declared.
- Data queries are a single `SELECT` or `WITH` statement.

Legacy manifests (no `api_version`) still load from the local plugins directory
(`ICEAGE_PLUGINS_DIR`), as `dbt-iceage` did before. They cannot be installed remotely and get no
permission checks. `iceage plugins list` marks them `[local, legacy manifest]`.

## Protocol

Every kind receives the same JSON-RPC 2.0 request:

```json
{"jsonrpc": "2.0", "id": "c0ffee", "method": "execute_action",
 "params": {
   "action": "check",
   "inputs": {"column": "revenue", "data": {"rows": [{"order_id": 1, "revenue": 10.5}]}},
   "context": {"hook_point": "pre-merge", "event": "pr.merging", "targets": "plugins_demo.orders",
               "branch": "pr_3", "pr_number": 3, "catalog_id": "site-a"}}}
```

It answers with one JSON-RPC response:

```json
{"jsonrpc": "2.0", "id": "c0ffee",
 "result": {
   "status": "failed",
   "logs": ["checked 4 rows: 1 negative revenue"],
   "artifacts": {"negative_rows": 1},
   "checks": [{"name": "no_negative_revenue", "ok": false, "detail": "1 rows negative (order_id 4)"}]}}
```

- `status` must be `passed` or `failed`. `logs` is a list of strings, `artifacts` an object, and
  each check needs `name` (string) and `ok` (boolean), with an optional `detail` (string).
- An error answer is `{"jsonrpc":"2.0","id":...,"error":{"code":-32000,"message":"..."}}`.
- A `failed` status, or an error, from a hook marked `critical` stops the operation. A pre-merge
  failure blocks the merge and fires `merge-blocked`.

How the request arrives depends on the kind:

| Kind | Request | Response | Limits |
|---|---|---|---|
| `cli_jsonrpc` | One line on stdin | One line on stdout; stderr goes to the log | Hook timeout (default 60 s) |
| `wasi` | One line on stdin of `_start` | One line on stdout (max 16 MiB); stderr max 64 KiB | 5e9 fuel, 512 MiB memory |
| `http` + `protocol: jsonrpc` | `POST` the request to the entrypoint, with the manifest's `headers` | The JSON-RPC response as the body | Hook timeout; no redirects |
| `http` + `protocol: webhook` | `POST` the rendered `body` (next section) | Any 2xx is `passed`; other statuses are `failed` | Hook timeout; no redirects |

Environment: every kind gets `ICEAGE_PLUGIN_ID` and one variable per declared secret, named as
declared (for example `SLACK_WEBHOOK_URL`). `http` plugins see secrets only through `${secret:NAME}`
in the entrypoint, headers and body.

## Webhook plugins (no code)

An `http` plugin with `protocol: webhook` has no code at all. IceAge renders the manifest's
`body` for each call and posts it. The [Slack notifier](../examples/plugins/slack-notify) and the
[OpenLineage emitter](../examples/plugins/openlineage-emitter) are both written this way.

```yaml
kind: http
entrypoint: "${secret:SLACK_WEBHOOK_URL}"
permissions:
  network: ["secret:SLACK_WEBHOOK_URL"]   # only the host of the URL the operator stores
  secrets: [SLACK_WEBHOOK_URL]
  hooks: [merge-blocked, post-merge, post-rollback]
http:
  protocol: webhook
  method: POST                  # any HTTP method; default POST
  headers: { Authorization: "Bearer ${secret:TOKEN}" }   # optional
  body:
    text: "IceAge: {{context.summary}}"
  action_bodies:                # optional: a different body per action
    notify_owner: { text: "..." }
```

Template rules:

- A string that is exactly `"{{path}}"` becomes the JSON value at that path (a number, a list,
  an object). Inside a longer string, `{{path}}` is replaced by its text.
- `${secret:NAME}` is replaced by the secret. Secret values are removed from logs and errors.
- `{"$each": "targets", "$template": {...}}` builds a list with one entry per item, and `{{item}}`
  is the current item.
- Paths start at `action`, `inputs`, `context`, `targets` (a list of table names), `event`, `now`
  (RFC 3339, UTC), `run_id` (a fresh UUID), `plugin` (`{id, version}`) or `iceage` (`{version}`).
- A `health_check` with no body of its own sends nothing. It checks that the secrets resolve and
  that the target host is allowed.

## Data inputs

A plugin can ask IceAge to run read-only queries before each call. That way a WASI module, which
has no network, can still check real rows:

```yaml
data:
  - name: rows
    sql: "SELECT * FROM {{table}}"         # the PR branch of the hook's target table
    limit: 100000                          # default 10000, maximum 100000
  - name: main_count
    sql: "SELECT COUNT(*) AS n FROM {{main_table}}"
```

- `{{table}}` is the hook's target table on the PR branch (`ns.table.branch_pr_3`).
  `{{main_table}}` is the same table on `main`.
- IceAge runs each query on Sail and puts the rows in `inputs.data.<name>` as a list of JSON objects.
- For a WASI plugin with `filesystem: read_only_inputs`, the rows go to a JSON Lines file instead,
  `/inputs/<name>.jsonl`, in a directory mounted read-only.
  `inputs.data.<name>` then holds `{"path": "/inputs/<name>.jsonl", "rows": N, "format": "jsonl"}`,
  which keeps large inputs off stdin. The example and template read either form.
- The queries come from the installed, digest-pinned manifest. Hook inputs cannot change them.

## Hook points and context

| Hook point | When | Can block | `context.event` |
|---|---|---|---|
| `pre-build` | Before a PR's bundle builds on its branch | yes (critical) | `pr.building` |
| `pre-merge` | After guardrails pass, before fast-forward to `main` | yes (critical) | `pr.merging` |
| `post-merge` | After `main` moves | no | `pr.merged` |
| `merge-blocked` | A guardrail or a critical pre-merge hook refused the merge | no (notify only) | `pr.blocked` |
| `pre-rollback` | Before `iceage revert` | yes (critical) | `table.reverting` |
| `post-rollback` | After a revert | no | `table.reverted` |

`params.context` always includes:

- `hook_point`, `hook_name`, `event`, `context_id` and `catalog_id`;
- `targets` (comma-separated table names) and `branch`;
- for PR events, `pr_number`, `pr_title`, `pr_author` and `pr_branch`;
- `summary`, one human-readable line.

`merge-blocked` also includes `blocked_by` and `reason`.

A hook calls a plugin with `plugin/<id>/<action> {json inputs}`. IceAge refuses to save the hook
when the plugin did not request that hook point. It refuses again at run time if the installed
permissions have changed since.

## Permissions, and what each kind enforces

The operator sees the requested permissions before installing and approves them with
`--approve`. An update that adds a permission needs `--approve` again.

Each permission is either enforced by IceAge or only declared. Declared means IceAge shows it to
the operator but cannot stop the plugin from going further.

| Permission | `wasi` | `http` | `cli_jsonrpc` (native) | `cli_jsonrpc` with `ICEAGE_PLUGIN_SANDBOX=docker` |
|---|---|---|---|---|
| `hooks` | **Enforced**: when the hook is saved and on every run | **Enforced** | **Enforced** | **Enforced** |
| `network` | **Enforced: none.** Sockets and name lookup are disabled; manifests that ask for hosts are rejected | **Enforced**: IceAge only connects to declared hosts (`secret:NAME` is the host of the stored URL) and does not follow redirects | **Declared only.** A native process can open any connection | **Partly enforced**: `--network=none` when no hosts are declared. With hosts it gets an unrestricted bridge network |
| `secrets` | **Enforced**: only declared secrets are passed in the env | **Enforced**: only declared `${secret:NAME}` are rendered | **Enforced** for what IceAge passes: the env is cleared, then only a short allowlist (`PATH`, `HOME`, locale, temp dirs, and `SYSTEMROOT`/`COMSPEC`/`USERPROFILE`/`PATHEXT` on Windows) plus declared secrets. **The process can still read files the IceAge user can read** | **Enforced**: only declared secrets enter the container |
| `filesystem` | **Enforced**: no preopened host directories; `read_only_inputs` mounts the data inputs read-only at `/inputs` | n/a (nothing runs on the host) | **Declared only** | **Enforced**: the plugin directory is mounted read-only, the root filesystem is read-only, and `/tmp` is a tmpfs |
| Package integrity | **Enforced**: the digest is re-checked before every run | **Enforced** (the manifest is the package) | **Enforced** | **Enforced** |
| Resources | Fuel 5e9, memory 512 MiB, output caps | Hook timeout | Hook timeout | Timeout, 512 MiB, 1 CPU, 64 pids, `--cap-drop=ALL`, `no-new-privileges` |

With `ICEAGE_PLUGIN_SANDBOX=docker`, `cli_jsonrpc` plugins with a `.py` entrypoint run in
`python:3.12-slim` (`ICEAGE_PYTHON_IMAGE`). Plugins with a `.sh` entrypoint run in
`debian:bookworm-slim` (`ICEAGE_BASH_IMAGE`). Other entrypoints are refused in that mode rather
than run unsandboxed. The plugin directory is mounted read-only at `/plugin`. Without that setting
a `cli_jsonrpc` plugin is code you are choosing to run as the IceAge user. Install shows that
warning every time.

## Sources, pinning and signatures

| Source | Example | What IceAge fetches |
|---|---|---|
| GitHub release | `github:acme/no-negative-revenue@v0.1.0` | The release asset ending in `.iceage-plugin.tar.gz`, checked against `SHA256SUMS` or `<asset>.sha256` from the same release. If the release has no such asset, it clones the tag instead |
| GitHub repo subdirectory | `github:acme/plugins@v1.2.0#plugins/soda` | Same, then uses the subdirectory |
| Git | `git+https://git.example.com/p.git@v1.0.0`, `git+file:///srv/p.git@v1.0.0#sub` | `git clone --depth 1 --branch <tag>`; records the commit |
| Archive URL | `https://example.com/p-1.0.0.iceage-plugin.tar.gz` | The archive. Its SHA-256 must match `--sha256`, `<url>.sha256` or a `SHA256SUMS` next to it |
| Registry | `registry:slack-notify` | The registry entry's source at its `latest` tag |
| Local directory | `./my-plugin` | The directory as it is (for development) |

Unpinned sources (no tag) are refused. Archives are extracted safely: paths that escape the target
directory are rejected, and so is any entry that is not a regular file or a directory (links,
devices).

**Package digest.** For every file except `.git/` and `iceage-plugin.sig`, IceAge computes the
SHA-256 of the file. It then hashes the sorted lines `"<file sha256>  <relative/path>\n"` to get
`sha256:<hex>`, so the digest does not depend on how the package was delivered. Symlinks are
refused. `iceage plugins digest <dir>` prints it.

**Store.** An installed package is copied to `<data dir>/.iceage/plugins/sha256-<hex>/`. The pin is
recorded with the plugin. It holds the source, tag, commit, digest, archive SHA-256, publisher,
whether the signature verified, the approved permissions, who approved and when. IceAge re-hashes
the stored files before every run and refuses to run them if they changed.

**Signatures.**

- If the manifest has `publisher.key`, the package must carry `iceage-plugin.sig`: a hex Ed25519
  signature over the raw 32-byte digest. IceAge verifies it on install and update.
- `--publisher-key <hex>` or `--require-signed` refuse anything else.
- A publisher key that is in IceAge's keyring (`iceage keys trust`) is shown as a trusted
  publisher. One that is `REVOKED` there is refused.
- An update signed by a different key than the installed version needs
  `--allow-publisher-change`.
- Registry entries marked `verified` carry the publisher key, and installs from them must match it.

A signature proves the package was not changed after the key holder signed it. It does not prove
who holds the key. That is what the keyring and the `verified` tier are for.

## Updates, removal, GitOps and audit

- `iceage plugins update <id>` lists newer tags from the source and changes nothing.
  `--to <tag>` shows the plan, and `--to <tag> --yes` applies it. Permissions added since the
  installed version need `--approve`. The old store directory is removed after the switch.
- `iceage plugins remove <id>` refuses while hooks use the plugin. `--force` disables those hooks
  and removes the plugin.
- `iceage gitops export` writes a `plugins:` list to `iceage-deployment.yaml`. Each entry has the
  id, source, version, digest, publisher key, approved permissions and whether it is enabled.
  Declared secret names go into `SECRETS_TEMPLATE.env.example` as `ICEAGE_SECRET_<NAME>=`.
- `iceage gitops import` installs each pinned plugin from its source. It refuses if the fetched
  digest differs from the exported one, or if the package now asks for more permissions than the
  export approved.
- Install, update, remove, restore and enable/disable are written to the hash-chained audit log
  (`plugin.install`, `plugin.update`, `plugin.remove`, `plugin.restore`, `plugin.toggle`), as are
  refused requests.

## Writing a plugin

Start from a template:

- [`templates/plugin-wasm-rust/`](../templates/plugin-wasm-rust): a Rust WASI check (`not_null`)
  with fixtures and a release workflow. Run `rustup target add wasm32-wasip1`, then `./build.sh`.
- [`templates/plugin-http/`](../templates/plugin-http): an HTTP JSON-RPC service (Python standard
  library only) with fixtures and a release workflow.

Test it the way IceAge will run it:

```bash
iceage plugins test ./my-plugin --strict
```

This checks the manifest against `api_version: 1`, checks that the entrypoint exists, prints the
digest, verifies the signature if the package is signed, and calls `health_check`. It then runs
each fixture in `fixtures/*.json`:

```json
{"action": "check", "name": "negative revenue fails",
 "inputs": {"column": "revenue", "data": {"rows": [{"order_id": 7, "revenue": -3.25}]}},
 "context": {"hook_point": "pre-merge"},
 "secrets": {"SLACK_WEBHOOK_URL": "{{capture_url}}"},
 "expect": {"status": "failed", "error_contains": "...", "body_has": ["text"]}}
```

`{{capture_url}}` points webhook and HTTP plugins at a local capture server, so `body_has` can
check what would have been sent. `--strict` fails if an action has no fixture. Inputs are checked
against `inputs_schema`, and every response against the schema above.

Release it:

```bash
iceage plugins keygen --out publisher.key        # once; put the public key in publisher.key
iceage plugins pack . --signing-key-file publisher.key
# -> dist/<id>-<version>.iceage-plugin.tar.gz and dist/SHA256SUMS; attach both to the v<version> release
```

`pack` writes a deterministic tar (sorted, mtime 0) and leaves out what `.iceageignore` lists, plus
`.git`, `target`, `dist` and `node_modules`. It signs the package when given a key. Each template's
`.github/workflows/release.yml` does this on every `v*` tag. Store the key as the
`ICEAGE_PUBLISHER_KEY` secret. These workflows have not been run on GitHub yet.

## Registry

[`registry/index.json`](../registry/index.json) lists plugins by id, source, latest tag, tier,
kind and description. `iceage plugins search <text>` reads it, and `registry:<id>` installs from it.
Set `ICEAGE_PLUGIN_INDEX` to a URL or file to use your own index.

- **community**: listed by pull request; IceAge maintainers check that `iceage plugins test --strict`
  passes on the tagged release, not what the plugin does.
- **verified**: also signed, and the entry pins `publisher_key`. Installs must match that key.

See [`registry/README.md`](../registry/README.md) to add an entry. The four entries in this repo
point at `v0.2.0` of `javaids33/iceage`, which has not been tagged yet.

## OpenLineage facet

The [OpenLineage emitter](../examples/plugins/openlineage-emitter) posts a
[RunEvent](https://openlineage.io/spec/2-0-2/OpenLineage.json) (spec 2-0-2) after every merge and
revert:

- `eventType` is `COMPLETE`. `job.namespace` is `iceage://<catalog_id>` and `job.name` is
  `<hook_point>:<tables>`.
- Each changed table is an output dataset, with namespace `iceage://<catalog_id>` and the table
  name as `name`.
- `run.facets.iceage` is a custom facet. It has `event` (`pr.merged` or `table.reverted`),
  `contextId`, `prNumber`, `prTitle` and `branch`, plus the required `_producer` and `_schemaURL`.
  `_schemaURL` points at this section.

OpenLineage's naming conventions have no Iceberg-catalog entry yet. `iceage://<catalog_id>` is
IceAge's own choice. If you emit lineage from Spark or Trino as well, map both to the same
namespace in your lineage backend.

## Plugins worth building next

These are ideas, not measured work. Effort assumes the templates above.

| Plugin | Kind | Hook points | Effort | Notes |
|---|---|---|---|---|
| **Soda Core** checks | `cli_jsonrpc` (docker sandbox), or `http` in front of Soda Cloud | pre-merge | Medium | Run a SodaCL file against `{{table}}` via Spark/Sail. Map scan results to `checks` |
| **Great Expectations** | `cli_jsonrpc` or `http` | pre-merge | Medium–high | Checkpoint against the PR branch. GX is heavy, so a long-running service is easier than spawning it per hook |
| **Pandera** | `cli_jsonrpc` | pre-merge | Low–medium | Validate `data` input rows against a schema module. No engine connection needed |
| **datacontract-cli** | `cli_jsonrpc` | pre-build, pre-merge | Low–medium | `datacontract test` against the branch. Fail on breaking schema or quality changes |
| **SQLFluff** lint | `cli_jsonrpc`, or `wasi` if built for WASI | pre-build | Low | Lint the PR's SQL bundle before it builds |
| Generic rules (not-null, unique, accepted values, freshness) | `wasi` | pre-merge | Low | Extend `templates/plugin-wasm-rust`. Runs with no network and no install |
| **DataHub** publisher | `http` webhook | post-merge, post-rollback | Low | DataHub accepts OpenLineage; point `openlineage-emitter` at it, or post MCPs for richer metadata |
| **OpenMetadata** publisher | `http` webhook | post-merge | Low–medium | OpenMetadata's OpenLineage endpoint, or its lineage API |
| **PagerDuty** (Events API v2) | `http` webhook | merge-blocked, post-rollback | Low | A copy of `slack-notify` with a PagerDuty body and routing key secret |
| **Microsoft Teams** | `http` webhook | merge-blocked, post-merge, post-rollback | Low | Teams workflow webhooks take Adaptive Cards. Same shape as `slack-notify` |
| **Airflow / Dagster / Prefect** (client side) | `http` webhook | post-merge | Low | Trigger a DAG run or job when `main` moves. Airflow `POST /api/v1/dags/{id}/dagRuns`, Dagster GraphQL `launchRun`, Prefect `create_flow_run_from_deployment` |

Engines and orchestrators that read or write IceAge-managed tables directly (Spark, Trino,
Databricks, Snowflake, Airflow operators) are covered on the `explore/engine-interop` branch. The
plugins above are the IceAge side: IceAge calls out to them.

## Reducing what IceAge maintainers maintain

- Plugins are installed from their authors' tags. IceAge does not vendor them.
- `iceage plugins test --strict` and the templates' release workflows let authors check and
  publish without an IceAge maintainer.
- The registry is one JSON file. Adding a community entry is a pull request that CI can check.
- Webhook plugins are a manifest only. Most notifiers and catalog publishers need no code, so
  there is nothing to keep patched.
- The contract is versioned (`api_version: 1`). A future version 2 can sit beside version 1
  instead of breaking installed plugins.
