# IceAge plugin template: HTTP service

Use this when the check needs a runtime IceAge should not host (a Python library, a JVM tool,
an existing internal service). You run the service; IceAge calls it.

There are two HTTP protocols (`http.protocol` in the manifest):

| protocol | IceAge sends | the service answers | use for |
|---|---|---|---|
| `jsonrpc` (this template) | a JSON-RPC 2.0 request (`execute_action`) | a JSON-RPC response with `status`, `logs`, `checks`, `artifacts` | checks and actions with logic |
| `webhook` | a JSON body rendered from the manifest template | any 2xx | notifications, lineage events; no code at all (see `examples/plugins/slack-notify`) |

Both are limited to the hosts in `permissions.network`, and IceAge never follows redirects.

## Request IceAge sends (`jsonrpc`)

```json
{"jsonrpc": "2.0", "id": "6f0e…", "method": "execute_action",
 "params": {"action": "check",
            "inputs": {"min_rows": 2, "data": {"rows": [{"a": 1}, {"a": 2}]}},
            "context": {"hook_point": "pre-merge", "event": "pr.merging", "catalog_id": "site-a",
                        "targets": "sales.orders", "branch": "pr-12-fix", "pr_number": "12",
                        "summary": "PR #12 \"fix\" by alice is about to merge: sales.orders"}}}
```

## Response it expects

```json
{"jsonrpc": "2.0", "id": "6f0e…",
 "result": {"status": "passed", "logs": ["2 rows"], "artifacts": {"rows": 2},
            "checks": [{"name": "min_rows", "ok": true, "detail": "2 >= 2"}]}}
```

## Try it

```bash
MY_SERVICE_TOKEN=dev python server.py &
iceage plugins test . --strict
```

Before publishing, point `entrypoint` and `permissions.network` at your real service.
