# IceAge Iceberg REST proxy: live run

This was run on 21 December 2026 against the quickstart infrastructure:

- MinIO;
- the Apache Iceberg REST fixture 1.10.1 on `:18181`, which is IceAge catalog `site-a`;
- LakeSail 0.8.0.

The IceAge build from branch `explore/engine-interop` ran natively on `127.0.0.1:18100`, with its
own empty state directory, in the default `dev_header` auth mode, with the background loop off.
Only the namespace `interop` was used. The design is in [INTEROP_ENGINES.md](INTEROP_ENGINES.md).

Scripts are in `tests/interop/`:

- `serve_iceage_18100.sh` starts IceAge;
- `run_live.sh` runs the three scripts below.

PyIceberg ran in the `exectable-demo` image (PyIceberg 0.12.0). pyspark-client 4.1.4 ran inside a
**second** LakeSail 0.8.0 container, `iceage-interop-sail`, whose only catalog is the proxy:

```text
SAIL_CATALOG__LIST=[{type="iceberg-rest", name="lake", uri="http://host.docker.internal:18100/iceberg"}]
```

## Results

| Step | Client | Result |
| --- | --- | --- |
| `/iceberg/v1/config?warehouse=site-a` returns `overrides.prefix=site-a`, no `uri` | curl | Pass |
| Create namespace and table, append, list and load through the proxy (`observe`) | PyIceberg | Pass |
| Commit audited as `OBSERVED` with `enforce_would: refused` | PyIceberg | Pass |
| Read with `header.X-IceAge-Consumer` registers a consumer on the table's `CURRENT` channel | PyIceberg | Pass |
| `enforce`: `append()` to `main` raises `ForbiddenError` with IceAge's message; `main` unchanged | PyIceberg | Pass |
| `enforce`: `create_branch` + `append(branch=)` pass; `/api/prs/from-branch` opens PR #1 (rows 3 → 4, diff 1) | PyIceberg | Pass |
| `redirect`: `append()` to `main` succeeds for the client; `main` unchanged; data on `ext_e9ddacc8`; PR #2 opened by the proxy | PyIceberg | Pass |
| PR #2 shows writer, engine, base snapshot, row diff with sample rows, and the `external_write_review` rule | API | Pass |
| The writer's own approval does not count; merging before an independent review is refused (422) | API | Pass |
| After `alice` approves, the merge fast-forwards `main` to the redirected snapshot; rows `[1,2,3,5,6]` | API + PyIceberg | Pass |
| `enforce`: `drop_table` refused with `ForbiddenError` | PyIceberg | Pass |
| `SELECT` through the proxy | Sail | Pass |
| `enforce`: `INSERT INTO interop.orders` refused; `main` unchanged | Sail | Pass. Sail shows "403 Forbidden" but not IceAge's message |
| `redirect`: `INSERT` succeeds for the client; `main` unchanged; `ext_731cd96c` created; PR #3 opened | Sail | Pass. The writer is recorded as `local-dev`, because Sail sent no identity |
| `INSERT INTO t.branch_x` before the branch exists | Sail | Fails as Iceberg specifies ("Cannot use branch (does not exist)") |
| `enforce`: `ALTER TABLE ... CREATE BRANCH audit_sail` + `INSERT INTO interop.orders.branch_audit_sail` pass; PR #4 from the branch | Sail | Pass |
| A path with `..` segments (`curl --path-as-is .../iceberg/v1/site-a/../../v1/config`) is refused with 400 before anything is forwarded | curl | Pass. Added after the main run; the PyIceberg and Sail scripts were re-run with this build and gave the same results (PRs #5–#7) |
| `cargo test --workspace` | — | Pass: 120 passed, 0 failed, 2 ignored (pre-existing) |

### Not run

- JVM Spark, Flink and Trino.
- `ICEAGE_AUTH_MODE=enforced`, with clients sending IceAge tokens.
- Multi-table `transactions/commit`.
- Quality gates from `main`'s attached code running on an external branch (`interop.orders` had no
  attached code, so the PR notes "no quality gates ran").

## Output

### Proxy config

```text
$ curl -s "http://127.0.0.1:18100/iceberg/v1/config?warehouse=site-a"   # summarised
{"defaults": {}, "overrides": {"prefix": "site-a"}, "endpoints": 26}
```

### PyIceberg (`tests/interop/pyiceberg_proxy.py`)

```text
[1] observe mode: PyIceberg creates interop.orders and appends through the proxy
  policy -> observe tables=['interop.*'] (HTTP 200)
  config prefix from proxy: site-a
  main: 712400892076806449 refs: {'main': 712400892076806449}

[2] reads through the proxy register a consumer
  channel create HTTP 200 interop-orders-current
  reader sees rows: [1, 2, 3]

[3] enforce mode: append to main is refused; branch write passes
  policy -> enforce tables=['interop.*'] (HTTP 200)
  ForbiddenError: ForbiddenException: IceAge: Commits to 'main' of interop.orders are protected by IceAge. Write to a branch instead (Spark: spark.wap.branch or INSERT INTO interop.orders.branch_<name>; PyIceberg: append(df, branch=...); Flink: toBranch) and open a data PR with
  main unchanged: True
  after branch append: main 712400892076806449 audit_py 8660641900523651306
  from-branch PR #1 status=AWAITING_REVIEW author=etl-bot rows base={'interop.orders': 3} head={'interop.orders': 4} diff=1

[4] redirect mode: append to main lands on a new branch and opens a PR
  policy -> redirect tables=['interop.*'] (HTTP 200)
  client saw success; main unchanged: True new branch: ['ext_e9ddacc8'] -> [2174832787424910038]
  rows on main: [1, 2, 3]
  PR #2 'PyIceberg/0.12.0 write to interop.orders (redirected from 'main')' status=AWAITING_REVIEW author=etl-bot
  external: {"source": "proxy_redirect", "writer": "etl-bot", "engine": "PyIceberg/0.12.0", "original_ref": "main", "request_id": "034654a33d4443d6adfee2e9931ee9f0", "fast_forward": {"interop.orders": true}, "notes": []}
  row diff: {"base_rows": 3, "head_rows": 5, "except_all_count": 2, "delta_percent": 66.66666666666666, "sample_added": [{"amount": 50.0, "order_id": 5}, {"amount": 60.0, "order_id": 6}], "sample_removed": []}
  comparison: Write by etl-bot (proxy_redirect). Diffed against snapshot 712400892076806449 that it was based on. main has no code attached, so no quality gates ran.
  guardrails: {"passed": false, "violations": ["written by etl-bot through proxy_redirect without signed code; needs an approval from someone other than the writer"], "warnings": []}

[5] the writer cannot approve its own write; another reviewer can; merge fast-forwards main
  approve by etl-bot: 200 AWAITING_REVIEW
  merge before review: 422 Blocked by guardrails: written by etl-bot through proxy_redirect without signed code; needs an approval from someone other than the writer
  approve by alice: 200 READY
  merge: 200 MERGED
  main now: 2174832787424910038 refs: ['main']
  rows on main: [1, 2, 3, 5, 6]

[6] enforce mode refuses dropping the protected table
  policy -> enforce tables=['interop.*'] (HTTP 200)
  ForbiddenError: ForbiddenException: IceAge: drop_table on interop.orders is refused; the table is protected by the proxy policy of catalog 'site-a'

[7] what IceAge recorded
  reads: {"count": 13, "last_at": "2026-12-21T17:52:40.264506100+00:00", "readers": {"actor:etl-bot": 12, "finance-dashboard": 1}}
  channel consumers: [('finance-dashboard', 'iceberg_rest_client', 1)]
  iceberg_proxy.policy.update  SUCCESS    platform-admin site-a   
  iceberg_proxy.drop_table     PASSED     etl-bot        interop.orders   
  iceberg_proxy.commit         OBSERVED   etl-bot        interop.orders observed refused 
  iceberg_proxy.policy.update  SUCCESS    platform-admin site-a   
  iceberg_proxy.commit         DENIED     etl-bot        interop.orders refused  
  iceberg_proxy.commit         PASSED     etl-bot        interop.orders branch_write  
  iceberg_proxy.commit         PASSED     etl-bot        interop.orders branch_write  
  pr.open_from_branch          SUCCESS    etl-bot        441b6a65-6aef-44d4-8d0c-8aabe8c4bab3   audit_py
  pr.close                     SUCCESS    platform-admin 441b6a65-6aef-44d4-8d0c-8aabe8c4bab3   
  iceberg_proxy.policy.update  SUCCESS    platform-admin site-a   
  iceberg_proxy.commit         REDIRECTED etl-bot        interop.orders redirected  ext_e9ddacc8
  iceberg_proxy.open_pr        SUCCESS    etl-bot        a50783f8-1645-4dc4-803b-647e26255892   
  pr.approve                   SUCCESS    etl-bot        a50783f8-1645-4dc4-803b-647e26255892   
  pr.merge                     DENIED     etl-bot        2   
  pr.approve                   SUCCESS    alice          a50783f8-1645-4dc4-803b-647e26255892   
  pr.merge                     SUCCESS    alice          a50783f8-1645-4dc4-803b-647e26255892   ext_e9ddacc8
  iceberg_proxy.policy.update  SUCCESS    platform-admin site-a   
  iceberg_proxy.drop_table     DENIED     etl-bot        interop.orders   
  policy -> observe tables=['interop.*'] (HTTP 200)
```

Notes on this output:

- **Step 7 `reads`.** The `actor:etl-bot` entries are the writer's own table loads. Callers named
  only by `X-IceAge-Actor` are counted, but they are not registered as channel consumers.
- **The first `drop_table PASSED`.** In `observe` mode the script resets the table by dropping it.
- **Line 3 of the PyIceberg output.** It is cut at 260 characters by the script. The full message
  ends "...open a data PR with POST /api/prs/from-branch, or ask an admin to set the proxy to
  redirect mode."

### pyspark-client → LakeSail 0.8.0 → proxy (`tests/interop/spark_proxy.py`)

```text
[1] read through the proxy
+--------+------+
|order_id|amount|
+--------+------+
|       1|  10.0|
|       2|  20.0|
|       3|  30.0|
|       5|  50.0|
|       6|  60.0|
+--------+------+
[2] enforce: INSERT INTO main
  policy -> enforce (HTTP 200)
  error: forbidden: Iceberg REST catalog commit forbidden for interop.orders: response error: status code 403 Forbidden
  main unchanged: True
[3] redirect: INSERT INTO main
  policy -> redirect (HTTP 200)
  insert returned without error
  main unchanged: True refs: {'ext_731cd96c': 6264029546726995733, 'main': 2174832787424910038}
+--------+
|order_id|
+--------+
|       1|
|       2|
|       3|
|       5|
|       6|
+--------+
  PR #3 'Sail/0.8.0 write to interop.orders (redirected from 'main')' status=AWAITING_REVIEW author=local-dev
[4] branch write syntax
  fails: INSERT INTO interop.orders.branch_audit_sail VALUES (9, 90.0) -> Cannot use branch (does not exist): audit_sail
  ok: SELECT * FROM interop.orders VERSION AS OF 'main'
  policy -> observe (HTTP 200)
```

### Sail branch write under `enforce` (`tests/interop/spark_branch.py`)

```text
policy enforce: 200
ok: ALTER TABLE interop.orders CREATE BRANCH audit_sail 
ok: INSERT INTO interop.orders.branch_audit_sail VALUES (9, 90.0) 
ok: SELECT order_id FROM interop.orders.branch_audit_sail ORDER BY order_id [1, 2, 3, 5, 6, 9]
from-branch PR #4 status=AWAITING_REVIEW base={'interop.orders': 5} head={'interop.orders': 6}
policy observe: 200
```

## Unit tests added

- **`iceage-server` (`iceberg_proxy::tests`):**
  - glob matching;
  - commit decisions in each mode: append, branch write, compaction, create, schema changes,
    `table-code.*` properties, protected-ref removal, and holding back `set-current-schema`;
  - path and prefix parsing;
  - config rewriting;
  - an end-to-end test against a mock upstream catalog. It covers `uri` stripping, upstream
    prefix insertion, the read counter, observe auditing, an enforce 403 that never reaches the
    upstream, branch commits passing, a drop refusal, and the redirect body arriving upstream with
    the branch name.
- **`iceage-cicd` (`external::tests`):**
  - fork-point detection, including when `main` has moved on;
  - the external guardrail report: an approval by the writer does not count, an independent
    approval passes, and `not_fast_forward` is not cleared by an approval.
