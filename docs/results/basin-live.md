# IceAge against Cloudflare Basin Catalog: live run

Run on 21 December 2026 from branch `fix/rest-catalog-prefix`. IceAge was a debug build of that
branch, run natively on `127.0.0.1:18099` with its own data directory. The catalog was Cloudflare
Basin Catalog (formerly R2 Data Catalog) over the R2 bucket `iceage-basin-test`. Sail was
`pysail==0.8.0` with `pyspark-client==4.1.4`, run natively on `127.0.0.1:15099`.

Account IDs, the catalog URI, the warehouse name, the token and the R2 keys are replaced with
`<placeholders>` below. Catalog-assigned table UUIDs are left in.

## Setup

The catalog and storage route were registered through the API. Credentials were loaded from an
env file into the helper process only, and responses were checked for the token and R2 secret
before printing.

```text
POST /api/storage-routes -> HTTP 200
{"id":"route-basin","name":"r2-iceage-basin-test","scheme":"s3","prefix":"s3://iceage-basin-test/",
 "provider":"aws_s3","config_json":{"bucket_name":"iceage-basin-test","endpoint":"<r2-endpoint>",
 "path_style":true,"region":"auto"},"credentials_json":{"access_key_id":"<r2-key-id>",
 "secret_access_key":"***"}, ...}

POST /api/catalogs -> HTTP 200
{"id":"basin","name":"Cloudflare Basin Catalog","uri":"<catalog-uri>","warehouse":"<warehouse>",
 "storage_route_id":"route-basin","sail_remote":null,"auth_type":"bearer", ...}
```

Without the prefix fix, the catalog rejects both of IceAge's old requests:

```text
GET {uri}/v1/namespaces (no prefix): 404
GET {uri}/v1/config (no warehouse): 400 {"error":{"message":"Warehouse name missing in query param
  for /config route","type":"MissingWarehouseQueryParam","code":400, ...}}
```

With the warehouse, `/v1/config` answers `{"overrides":{"prefix":"<catalog uuid>"},"defaults":{},
"endpoints":[...]}`.

## Phase 1: reads (catalog `basin`, no Sail): passed

`GET /api/catalogs/basin/tree`:

```json
{"catalog_id":"basin","namespaces":[{"namespace":"iceage_probe","assets":[{"fqn":"iceage_probe.orders_revenue",
 "asset_kind":"table","snapshot_count":3,"current_snapshot_id":"7274013991579735443",
 "code_status":"UNMANAGED_WRITE","branches":["lts_v1","main","release_v1_0"],"total_records":3}]}]}
```

`GET /api/catalogs/basin/tables/iceage_probe.orders_revenue` (abridged). The preview rows are read
from R2 Parquet through the storage route:

```text
location = s3://iceage-basin-test/__r2_data_catalog/01a29984-f0f4-76e3-9f02-46859e15448c/01a29984-f8b2-71e2-871e-b1f1ed9104b2
refs = [lts_v1 branch 5026648954160750463, main branch 7274013991579735443, release_v1_0 tag 5026648954160750463]
snapshots = [(5026648954160750463, append, UNMANAGED_WRITE), (1624118463336350014, append, UNMANAGED_WRITE),
             (7274013991579735443, append, UNMANAGED_WRITE)]
branch_summaries: main row_count 3 (CURRENT), lts_v1 row_count 2 (LTS), release_v1_0 tag
preview = {"columns":["day","orders","revenue"],"rows":[{"day":"2026-12-21","orders":1,"revenue":10.0},
           {"day":"2026-12-18","orders":2,"revenue":400.0},{"day":"2026-12-19","orders":2,"revenue":600.0}],
           "row_count":3,"elapsed_ms":985}
```

`iceage --api-url http://127.0.0.1:18099 --catalog basin log iceage_probe.orders_revenue`:

```text
Commit Log for basin.iceage_probe.orders_revenue (hold=false)
  * 7274013991579735443 | op=append | refs=main | code=UNMANAGED_WRITE | signer=-
  * 1624118463336350014 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 5026648954160750463 | op=append | refs=lts_v1,release_v1_0 | code=UNMANAGED_WRITE | signer=-
```

`POST /api/asset-health/evaluate {"catalog_id":"basin"}`:

```json
{"overall_score":89,"total_assets":1,"healthy_count":1,"assets":[{"asset_fqn":"iceage_probe.orders_revenue",
 "score":89,"freshness_score":100,"quality_score":100,"contract_score":55,"maintenance_score":100,
 "unsigned_writes_count":3,"issues":[{"code":"unmanaged_write","severity":"warning",
 "message":"Snapshot 7274013991579735443 on iceage_probe.orders_revenue was written without attached table code"}]}]}
```

## Phase 2a: writes with IceAge committing itself (catalog `basin`, no Sail): passed

Bundles were Python `exec` bundles (`protocol: jsonl`) in a local Git repository registered through
`POST /api/git-repos`. PRs were opened with `POST /api/git-repos/{id}/open-pr`, approved by a
second actor, and merged. With no `sail_remote`, IceAge runs the bundle, writes Parquet, Avro
manifests and the Puffin code file to R2 through the storage route, and commits through the REST
API.

| PR | Target | Base → head | Result |
| --- | --- | --- | --- |
| #1 | `iceage_live.orders_raw` (new namespace and table) | `null` → `936574743134190007` | READY, workflow PASSED (5/5 steps), MERGED |
| #2 | `iceage_live.orders_daily` v1 (input `orders_raw`) | `null` → `2709971851089509114` | READY, MERGED |
| #3 | `iceage_live.orders_daily` v2 (refunds excluded) | `2709971851089509114` → `3380334041290989958` | READY, MERGED |

PR #3 row diff:

```json
{"base_rows":3,"head_rows":3,"except_all_count":2,"delta_percent":0.0,
 "sample_added":[{"day":"2026-12-20","orders":1,"revenue":1000.0}],
 "sample_removed":[{"day":"2026-12-20","orders":2,"revenue":960.0}]}
comparison: {"mode":"main_snapshot","note":"main was built from the same input snapshots, so the row diff shows only the effect of the code change.",
 "candidate_inputs":{"orders":"936574743134190007"},"main_inputs":{"orders":"936574743134190007"}}
```

Before the merge the table had refs `main → 2709971851089509114` and `pr_3 → 3380334041290989958`.
After the merge it had only `main → 3380334041290989958`: a fast-forward, with the PR branch dropped.

Revert:

```text
$ iceage --api-url http://127.0.0.1:18099 --catalog basin revert iceage_live.orders_daily
Reverted iceage_live.orders_daily to snapshot 2709971851089509114 (hold=true)

current_snapshot_id = 2709971851089509114 | active_code_status = SIGNED_VERIFIED | hold = True
preview rows = [{"day":"2026-12-18","orders":2,"revenue":400.0},{"day":"2026-12-19","orders":1,"revenue":600.0},
                {"day":"2026-12-20","orders":2,"revenue":960.0}]

$ iceage ... log iceage_live.orders_daily
Commit Log for basin.iceage_live.orders_daily (hold=true)
  * 3380334041290989958 | op=overwrite | refs=- | code=SIGNED_VERIFIED | signer=97d1da55...
  * 2709971851089509114 | op=overwrite | refs=main | code=SIGNED_VERIFIED | signer=97d1da55...
```

The Puffin code read back from R2: every IceAge snapshot shows `SIGNED_VERIFIED`, and table detail
lists the bundle files (`manifest.json`, `run.py`) that IceAge read from the Puffin file in the
table location. So Basin accepted IceAge's `set-statistics` update, and the blob round-trips
through R2.

## Phase 2b: writes through Sail 0.8.0 (catalog `basin-sail`): partly passed

Sail was started with:

```text
SAIL_CATALOG__LIST=[{type="iceberg-rest", name="lake", uri="<catalog-uri>", warehouse="<warehouse>", bearer_access_token="<token>"}]
SAIL_CATALOG__DEFAULT_CATALOG=lake
AWS_ENDPOINT=<r2-endpoint>  AWS_REGION=auto  AWS_ACCESS_KEY_ID=<r2-key-id>  AWS_SECRET_ACCESS_KEY=<r2-secret>
```

IceAge needs the Sail catalog to be named `lake`, because it calls `lake.system.fast_forward`.
Sail 0.8.0 runs the `/v1/config` handshake with `warehouse` itself, and reads `s3://` paths with
`AmazonS3Builder::from_env()`.

Reads through Sail (pyspark-client):

```text
SHOW NAMESPACES                -> iceage_probe, iceage_live
SHOW TABLES IN iceage_live     -> orders_raw, orders_daily
SELECT * FROM iceage_live.orders_daily ORDER BY day
|2026-12-18|2|400.0| |2026-12-19|1|600.0| |2026-12-20|2|960.0|
SELECT * FROM iceage_probe.orders_revenue ORDER BY day
|2026-12-18|2|400.0| |2026-12-19|2|600.0| |2026-12-21|1|10.0|
```

So Sail reads tables that IceAge wrote, including ones whose snapshots carry IceAge's Puffin code
file.

| PR | Target | Result |
| --- | --- | --- |
| #4 | `iceage_live.orders_daily_sail` v1, SQL bundle (new table) | READY, MERGED. The SQL ran on Sail. Because the table had no snapshots, IceAge wrote the branch through REST, then merged with `CALL lake.system.fast_forward` on Sail. Code `SIGNED_VERIFIED`. |
| #5 | same table, v2 (Sail writes the PR branch) | **Failed**: `HTTP 502 Execution error: LakeSail ExecutePlan failed (Internal error): Failed to load table iceage_live.orders_daily_sail.branch_pr_5: response error: status code 404 Not Found` |

Cause: Sail 0.8.0 first resolves `iceage_live.orders_daily_sail.branch_pr_5` as table
`branch_pr_5` in namespace `iceage_live.orders_daily_sail`. It maps the 404 to "not found", which
lets it fall back to the branch, only for error types `NoSuchTableException` and
`NoSuchNamespaceException` (`load_table_result` in `crates/sail-catalog-iceberg/src/provider.rs`
at tag `v0.8.0`). Basin's 404 body for that lookup is:

```json
{"error":{"message":"Table not found or action can_get_metadata forbidden for Anonymous","type":"TableActionForbidden","code":404, ...}}
```

The local Apache fixture returns `"type":"NoSuchTableException"` for the same lookup. The spec's
404 for `loadTable` is "Not Found - NoSuchTableException, table to load does not exist". The same
error makes `SELECT * FROM iceage_live.orders_daily_sail.branch_main` fail on Sail, while
`VERSION AS OF 'main'` works. IceAge does not work around it. Possible fixes upstream: Sail could
treat any 404 from `loadTable` as not found, or Basin could return `NoSuchTableException`.

Side effect: Sail's `ALTER TABLE ... CREATE BRANCH pr_5` had already run, so a `pr_5` branch was
left on the table with no PR record. It was removed with
`POST /api/catalogs/basin/tables/iceage_live.orders_daily_sail/branches/pr_5/drop`.

Sail logged `Iceberg REST catalog table ... advertises vended storage credentials, which is not
implemented yet` for every Basin table, and used the S3 credentials from its environment.

## Secrets

- The IceAge server logs from both runs (29 KB) contain neither the token nor the R2 secret.
  Checked by searching for the exact values.
- `GET /api/catalogs` does not return `auth_config`. `GET /api/storage-routes` returns
  `secret_access_key: "***"`. The R2 `access_key_id`, which is the API token's id rather than its
  value, is returned unmasked, as for any S3 route.
- `GET /api/gitops/bundle` failed with `SECURITY_VIOLATION ... detected unmasked Bearer ***`. This
  was a false positive on the YAML line `auth_type: bearer`. After the fix in this branch it
  returns HTTP 200, with `ICEAGE_SECRET_CATALOG_BASIN_TOKEN` and
  `ICEAGE_SECRET_ROUTE_ROUTE_BASIN_SECRET_ACCESS_KEY` placeholders and no secret values.
- IceAge's SQLite state database holds the token and the R2 secret in plain text, as it does for
  every catalog and route.

## Not covered

- PyIceberg and Spark JVM reads of the IceAge-written Basin tables. Only Sail read them here.
- Basin compaction. It is enabled by default but has no service credential (`credential_status`
  "absent"), so it did not run during the test.
- Credential vending and remote signing. IceAge does not request them.
