# Plugins: recorded end-to-end run

This run was recorded on 21 December 2026 against the local quickstart infrastructure:

- Iceberg REST on `:18181`, MinIO on `:19000` and LakeSail on `:15051`.
- An IceAge debug build serving on `:18101`, with its own data directory.
- One namespace, `plugins_demo`, which this run created.

The output below is copied from the terminal. Long scratch-directory paths are shortened to
`<scratch>`, and timestamps and ids are as they came out. No secret values appear: the webhook
URLs point at a local mock.

Nothing here touched github.com. A small local server (`mock_services.py`, about 70 lines of
standard-library Python) played three parts on `:18102`:

- the GitHub releases API: `GET /repos/{owner}/{repo}/releases[/tags/{tag}]` and asset downloads;
- a Slack incoming webhook: `POST /services/...`;
- an OpenLineage endpoint: `POST /api/v1/lineage`.

The two webhooks appended every body they received to a file. IceAge was pointed at the server
with `ICEAGE_GITHUB_API_URL` and `ICEAGE_GITHUB_URL`.

## What was shown

| Step | Result |
|---|---|
| Install a signed WASI plugin from a (mock) GitHub release: plan first, then `--approve` | pass |
| Install two webhook plugins from a local git repo tagged `v0.1.0` (`git+file://…@v0.1.0#subdir`) | pass |
| `plugins list` shows source, tag, digest and signed/unsigned | pass |
| Refuse a hook at a point the plugin did not request | pass (HTTP 400) |
| Bad Data PR (a negative revenue row) is blocked by the WASI gate, which read the real branch rows from Sail | pass (merge refused, HTTP 422) |
| The block fires `merge-blocked`, and the Slack mock receives the message | pass |
| Good Data PR merges; Slack and OpenLineage mocks receive `pr.merged` | pass |
| `iceage revert` fires `post-rollback`; Slack and OpenLineage receive `table.reverted` | pass |
| `plugins update` lists the new tag, shows the plan, and applies only with `--yes` | pass |
| Editing a file in the plugin store makes IceAge refuse to run it until restored | pass |
| `plugins remove` refuses while hooks use the plugin | pass (HTTP 409) |
| Audit log has `plugin.install` and `plugin.update`; GitOps export has the pins | pass |
| `iceage plugins test --strict` on the examples (offline conformance) | pass |

## 1. Author side: a signed release and a tagged repo

The WASI example was copied to an "author" directory. The author generated a publisher key, put
the public key in the manifest, and packed a signed release into the mock's release folder:

```text
$ iceage plugins keygen --out <scratch>/authors/acme-publisher.key
Private key written to <scratch>/authors/acme-publisher.key (keep it secret; store it as a CI secret)
Add to iceage-plugin.yaml:
  publisher:
    name: <you>
    key: c41eac885dfd77a4f261116b3406aea4fc458a01a51a89387b8ea52e9429c993

$ iceage plugins pack . --out <scratch>/releases/acme/no-negative-revenue/v0.1.0 --signing-key-file <scratch>/authors/acme-publisher.key
Packed no-negative-revenue 0.1.0
  archive  <scratch>/releases/acme/no-negative-revenue/v0.1.0\no-negative-revenue-0.1.0.iceage-plugin.tar.gz
  sha256   a898233783817a3f148adadd49c1100ed74be92024151dd17bcd5b49e361e9ac
  digest   sha256:d4cc00b9676793700269f0acbc80d39f8a042ad865557ecdbe7fddca49cdf7b3
  signed   true
  sums     <scratch>/releases/acme/no-negative-revenue/v0.1.0\SHA256SUMS
```

The two notifiers went into an ordinary git repository, committed once and tagged `v0.1.0`:

```text
$ git log --oneline; git tag; ls
570a034 notifiers 0.1.0
v0.1.0
openlineage-emitter
slack-notify
```

## 2. Install

The first install shows the permissions and installs nothing:

```text
$ iceage plugins install github:acme/no-negative-revenue@v0.1.0 --publisher-key c41eac885dfd77a4f261116b3406aea4fc458a01a51a89387b8ea52e9429c993
no-negative-revenue 0.1.0 requests the permissions below; re-run with --approve to install
  plugin     no-negative-revenue 0.1.0 (wasi)
  source     github:acme/no-negative-revenue@v0.1.0
  digest     sha256:d4cc00b9676793700269f0acbc80d39f8a042ad865557ecdbe7fddca49cdf7b3
  archive    sha256 a898233783817a3f148adadd49c1100ed74be92024151dd17bcd5b49e361e9ac (checked)
  publisher  Acme Data Team — signature verified
  permissions requested:
    network:    none
    secrets:    none
    hooks:      pre-merge, pre-build
    filesystem: read_only_inputs
  warning: publisher key is not in this IceAge's trusted keyring (integrity is checked; identity is not)

$ iceage plugins install github:acme/no-negative-revenue@v0.1.0 --publisher-key c41eac…c993 --approve
installed no-negative-revenue 0.1.0 (sha256:d4cc00b9676793700269f0acbc80d39f8a042ad865557ecdbe7fddca49cdf7b3)
  (same plan as above)
```

The mock's log shows IceAge fetching the release, the asset and `SHA256SUMS`:

```text
mock: "GET /repos/acme/no-negative-revenue/releases/tags/v0.1.0 HTTP/1.1" 200 -
mock: "GET /download/acme/no-negative-revenue/v0.1.0/no-negative-revenue-0.1.0.iceage-plugin.tar.gz HTTP/1.1" 200 -
mock: "GET /download/acme/no-negative-revenue/v0.1.0/SHA256SUMS HTTP/1.1" 200 -
```

The notifiers came from the local tagged git repo:

```text
$ iceage plugins install git+file:///<scratch>/authors/notifiers-repo@v0.1.0#slack-notify --approve
installed slack-notify 0.1.0 (sha256:a48127aed4a8d77cdc1acf25702b8d15454e87c91138d0f23f2771921829bb1b)
  plugin     slack-notify 0.1.0 (http)
  source     git+file:///<scratch>/authors/notifiers-repo@v0.1.0#slack-notify
  digest     sha256:a48127aed4a8d77cdc1acf25702b8d15454e87c91138d0f23f2771921829bb1b
  commit     570a034e583a0127862bfb7faa6e141dca8641b8
  publisher  (none) — signature unsigned
  permissions requested:
    network:    secret:SLACK_WEBHOOK_URL
    secrets:    SLACK_WEBHOOK_URL
    hooks:      merge-blocked, post-merge, post-rollback
    filesystem: none
  warning: package is unsigned (no publisher.key in the manifest)

$ iceage plugins install git+file:///<scratch>/authors/notifiers-repo@v0.1.0#openlineage-emitter --approve
installed openlineage-emitter 0.1.0 (sha256:5396efa2658ee4ba0001cd45151abeb2caa07f391f7a4423a5bbc8b2c6beb715)
  ...
  commit     570a034e583a0127862bfb7faa6e141dca8641b8
  permissions requested:
    network:    secret:OPENLINEAGE_URL
    secrets:    OPENLINEAGE_URL
    hooks:      post-merge, post-rollback
    filesystem: none

$ iceage plugins list
no-negative-revenue v0.1.0 (wasi) enabled=true [github:acme/no-negative-revenue@v0.1.0 sha256:d4cc00b96767 signed]
openlineage-emitter v0.1.0 (http) enabled=true [git+file:///<scratch>/authors/notifiers-repo@v0.1.0#openlineage-emitter sha256:5396efa2658e unsigned]
slack-notify v0.1.0 (http) enabled=true [git+file:///<scratch>/authors/notifiers-repo@v0.1.0#slack-notify sha256:a48127aed4a8 unsigned]
dbt-iceage v0.1.0 (cli_jsonrpc) enabled=true
```

`dbt-iceage` was found in the local plugins directory, not installed, so it has no pin. Since this
run, `list` labels such plugins `[local]`.

The server had `ICEAGE_SECRET_SLACK_WEBHOOK_URL=http://127.0.0.1:18102/services/T000/B000/demo` and
`ICEAGE_SECRET_OPENLINEAGE_URL=http://127.0.0.1:18102/api/v1/lineage`.

## 3. Hooks

The table `plugins_demo.orders` was seeded with three rows by PR #1, merged before any hooks
existed. Then the hooks were added:

```text
$ iceage hooks add --name revenue-gate --point pre-merge --kind plugin --command 'plugin/no-negative-revenue/check {"column":"revenue","max_change_pct":50}' --critical true
Added hook 'revenue-gate' ("bc53291a-c7dc-42fa-a8f8-f80cd2d7f1c5")
$ iceage hooks add --name slack-blocked --point merge-blocked --kind plugin --command 'plugin/slack-notify/notify' --critical false
Added hook 'slack-blocked' ("8b449b37-c96b-4854-9315-a34189666783")
  (and slack-merged, slack-reverted, lineage-merged, lineage-reverted the same way)

$ iceage hooks add --name bad-point --point post-merge --kind plugin --command 'plugin/no-negative-revenue/check {}'
error: HTTP 400: Security violation: plugin "no-negative-revenue" did not request the "post-merge" hook (it may run at: pre-merge, pre-build)
```

## 4. A bad Data PR is blocked

PR #2 rebuilds the table with a refund loaded as an order with negative revenue:

```text
$ iceage pr open --target plugins_demo.orders --kind sql --title "Load refunds as orders" --author dana --code "SELECT ... FROM VALUES (1,'acme',120.0),(2,'globex',80.5),(3,'initech',42.0),(4,'globex',-75.0) AS t(order_id, customer, revenue)"
Opened PR #2 [READY]

$ iceage pr merge 2
error: HTTP 422: Lifecycle hook 'revenue-gate' failed: Plugin error: plugin no-negative-revenue/check failed: checked 4 rows: 1 negative revenue, 0 without a numeric revenue; no_negative_revenue: 1 rows negative (order_id 4)
exit=1
```

The WebAssembly module has no network access. IceAge ran the manifest's read-only queries on Sail
against the PR branch (`plugins_demo.orders.branch_pr_2`) and against `main`. It wrote the rows to
`/inputs/*.jsonl`, mounted read-only, and the module found `order_id 4`.

The block fired `merge-blocked`. The Slack mock received:

```json
{"text": "IceAge: PR #2 \"Load refunds as orders\" by dana was blocked: plugins_demo.orders — Plugin error: plugin no-negative-revenue/check failed: checked 4 rows: 1 negative revenue, 0 without a numeric revenue; no_negative_revenue: 1 rows negative (order_id 4)",
 "blocks": [
  {"type": "section", "text": {"type": "mrkdwn", "text": "*pr.blocked* · catalog `site-a`\nPR #2 \"Load refunds as orders\" by dana was blocked: plugins_demo.orders — Plugin error: ... (order_id 4)"}},
  {"type": "context", "elements": [{"type": "mrkdwn", "text": "tables: plugins_demo.orders · branch: pr_2 · 2026-12-21T18:09:20.857Z"}]}]}
```

## 5. A good Data PR merges

```text
$ iceage pr open --target plugins_demo.orders --kind sql --title "Add December orders" --author dana --code "SELECT ... FROM VALUES (1,'acme',120.0),(2,'globex',80.5),(3,'initech',42.0),(4,'umbrella',15.0) AS t(order_id, customer, revenue)"
Opened PR #3 [READY]

$ iceage pr merge 3
Merged PR #3 -> main
exit=0
```

The gate passed: no negative values, and 4 rows against 3 on `main` is a 33% change, within the
50% limit. The post-merge hooks posted to Slack:

```json
{"text": "IceAge: PR #3 \"Add December orders\" by dana merged: plugins_demo.orders",
 "blocks": [
  {"type": "section", "text": {"type": "mrkdwn", "text": "*pr.merged* · catalog `site-a`\nPR #3 \"Add December orders\" by dana merged: plugins_demo.orders"}},
  {"type": "context", "elements": [{"type": "mrkdwn", "text": "tables: plugins_demo.orders · branch: main · 2026-12-21T18:09:31.447Z"}]}]}
```

and to OpenLineage:

```json
{"eventType": "COMPLETE",
 "eventTime": "2026-12-21T18:09:31.466Z",
 "producer": "https://github.com/javaids33/iceage/tree/main/examples/plugins/openlineage-emitter",
 "schemaURL": "https://openlineage.io/spec/2-0-2/OpenLineage.json#/$defs/RunEvent",
 "run": {"runId": "b12a5c5d-0bfc-4f2e-99b2-0152d95650f8",
         "facets": {"iceage": {"_producer": "https://github.com/javaids33/iceage/tree/main/examples/plugins/openlineage-emitter",
                               "_schemaURL": "https://github.com/javaids33/iceage/blob/main/docs/PLUGINS.md#openlineage-facet",
                               "event": "pr.merged", "contextId": "96d94f95-8262-4a37-8a96-71bb1a88b677",
                               "prNumber": "3", "prTitle": "Add December orders", "branch": "main"}}},
 "job": {"namespace": "iceage://site-a", "name": "post-merge:plugins_demo.orders"},
 "inputs": [],
 "outputs": [{"namespace": "iceage://site-a", "name": "plugins_demo.orders"}]}
```

All the fields a 2-0-2 RunEvent requires are present: `eventTime`, `producer`, `schemaURL`,
`run.runId` (a UUID), and `job.namespace` and `job.name`. Each dataset has a namespace and a name.

## 6. Revert

```text
$ iceage revert plugins_demo.orders --no-hold
Reverted plugins_demo.orders to snapshot 836565152362540573 (hold=false)
```

Slack received `*table.reverted* · catalog `site-a`\nreverted: plugins_demo.orders`. OpenLineage
received a RunEvent with job name `post-rollback:plugins_demo.orders` and facet event
`table.reverted`. `prNumber` and `prTitle` are null because a revert has no PR.

## 7. Update

The author bumped the version to 0.2.0 and packed a signed `v0.2.0` release:

```text
$ iceage plugins update no-negative-revenue
no-negative-revenue installed v0.1.0 from github:acme/no-negative-revenue@v0.1.0
  newer: v0.2.0
  apply with: iceage plugins update no-negative-revenue --to v0.2.0 --yes

$ iceage plugins update no-negative-revenue --to v0.2.0
update no-negative-revenue v0.1.0 -> v0.2.0? re-run with --yes to apply
  ...
  digest     sha256:8632439eb5ea2855927ac4507f6f2ce64749b3387e81e407e5f2d523ac30c3e3
  publisher  Acme Data Team — signature verified

$ iceage plugins update no-negative-revenue --to v0.2.0 --yes
updated no-negative-revenue v0.1.0 -> v0.2.0

$ iceage plugins list
no-negative-revenue v0.2.0 (wasi) enabled=true [github:acme/no-negative-revenue@v0.2.0 sha256:8632439eb5ea signed]
...
```

The old store directory was removed after the switch. Two changes were made after this step:

- The plan no longer prints an empty "new since installed version" line when no permissions were
  added.
- `install` without `--approve` and `update --to` without `--yes` now exit with status 2, so a
  script cannot mistake a plan for an install.

## 8. Tampering, removal, audit, GitOps

```text
$ iceage plugins run slack-notify --action health_check
Plugin slack-notify/health_check -> passed
  webhook target 127.0.0.1 is allowed and all secrets resolved; nothing sent

# edit iceage-plugin.yaml inside <data>/.iceage/plugins/sha256-a48127…/
$ iceage plugins run slack-notify --action health_check
error: HTTP 400: Security violation: plugin 'slack-notify' files changed since install (pinned sha256:a48127aed4a8d77cdc1acf25702b8d15454e87c91138d0f23f2771921829bb1b, found sha256:557645ed5a26071b15257c53f46bfc5e2925c7c3b85b22887f2964b97e0b74d8); reinstall it

# restore the file
$ iceage plugins run slack-notify --action health_check
Plugin slack-notify/health_check -> passed

$ iceage plugins remove slack-notify
error: HTTP 409: Conflict: plugin "slack-notify" is used by hooks: slack-blocked (merge-blocked), slack-merged (post-merge), slack-reverted (post-rollback); remove them or pass --force to disable them

$ iceage audit list | grep plugin
2026-12-21T18:09:58.855223+00:00 | local-dev (admin) | plugin.update plugin [SUCCESS]
2026-12-21T18:08:19.998058900+00:00 | local-dev (admin) | plugin.install plugin [SUCCESS]
2026-12-21T18:08:19.820553100+00:00 | local-dev (admin) | plugin.install plugin [SUCCESS]
2026-12-21T18:08:15.456514300+00:00 | local-dev (admin) | plugin.install plugin [SUCCESS]
```

`iceage gitops export --out <scratch>/gitops-out` wrote the pins to `iceage-deployment.yaml`:

```yaml
plugins:
- id: no-negative-revenue
  source: github:acme/no-negative-revenue@v0.2.0
  version: v0.2.0
  digest: sha256:8632439eb5ea2855927ac4507f6f2ce64749b3387e81e407e5f2d523ac30c3e3
  publisher_key: c41eac885dfd77a4f261116b3406aea4fc458a01a51a89387b8ea52e9429c993
  permissions:
    network: []
    secrets: []
    hooks:
    - pre-merge
    - pre-build
    filesystem: read_only_inputs
  enabled: true
- id: openlineage-emitter
  ...
```

Since this run, the export also lists each plugin's secrets in `SECRETS_TEMPLATE.env.example`, for
example `ICEAGE_SECRET_SLACK_WEBHOOK_URL=`. This run did not import the export into a fresh
IceAge. That path is covered by the integration test
`github_release_install_checks_sha_and_signature_then_updates_with_approval` in
[`crates/iceage-ops/tests/plugin_ecosystem.rs`](../crates/iceage-ops/tests/plugin_ecosystem.rs).

## 9. Conformance, offline

```text
$ iceage plugins test examples/plugins/no-negative-revenue --strict
Conformance: no-negative-revenue (…\examples\plugins\no-negative-revenue)
  PASS  manifest parses
  PASS  manifest meets api_version 1
  PASS  entrypoint exists — ./plugin.wasm
  PASS  package digest — sha256:345974c57cbae634ae02b3c1830975c123b76ed403cb90821ec26496337c49e9
  SKIP  signature — no publisher.key (unsigned plugin)
  PASS  health_check [default] — status passed; checks: module_loaded=ok; log: no-negative-revenue ready (wasm32-wasip1)
  PASS  check [negative revenue fails] — status failed; checks: no_negative_revenue=FAIL; log: checked 2 rows: 1 negative revenue, 0 without a numeric revenue
  PASS  check [clean branch passes] — status passed; checks: no_negative_revenue=ok, row_count_within_pct_of_main=ok
  PASS  check [row count swing fails] — status failed; checks: no_negative_revenue=ok, row_count_within_pct_of_main=FAIL
  PASS  check [refused at an undeclared hook point] — refused as expected: Security violation: plugin 'no-negative-revenue' is not permitted to run at hook point "post-merge" (declared hooks: pre-merge, pre-build)
  PASS  sandbox_probe [network, host files and writes are denied] — status passed; checks: network_denied=ok, fs_denied /etc/passwd=ok, fs_denied C:/Windows/win.ini=ok, fs_denied /=ok, fs_denied /inputs/../=ok, inputs_read_only=ok, env_minimal=ok
RESULT: conformant

$ iceage plugins test examples/plugins/slack-notify --strict
  ...
  PASS  notify [refuses without the secret] — refused as expected: Plugin error: secret "SLACK_WEBHOOK_URL" is not available (declare it under permissions.secrets and set ICEAGE_SECRET_SLACK_WEBHOOK_URL)
  PASS  notify [merged message reaches the webhook] — status passed; checks: webhook_delivery=ok; log: POST 127.0.0.1 -> HTTP 200
  PASS  notify [refused at an undeclared hook point] — refused as expected: Security violation: plugin 'slack-notify' is not permitted to run at hook point "pre-merge" (declared hooks: merge-blocked, post-merge, post-rollback)
RESULT: conformant
```

These also passed with `--strict` during development:

- `openlineage-emitter`;
- `templates/plugin-wasm-rust`, after `./build.sh`;
- `templates/plugin-http`, with `python server.py` running;
- `plugins/dbt-iceage`, natively and with `ICEAGE_PLUGIN_SANDBOX=docker`.

Inside Docker, `dbt-iceage` saw Linux, no network, a read-only plugin directory, and only
`ICEAGE_PLUGIN_ID` plus its declared secret in its environment.

## Not shown here

- A real GitHub release. The release workflows in `templates/*/.github/workflows/release.yml` have
  not run on GitHub.
- Real Slack, Marquez or DataHub endpoints. Only the local mock received the bodies.
- A `cli_jsonrpc` plugin running natively is not sandboxed. The docker mode is opt-in.
