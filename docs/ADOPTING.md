# Adopting an existing Iceberg table

You do not have to create tables through IceAge. Point IceAge at the Iceberg REST catalog you
already use and it reads the history that is already in the table metadata. The first PR you merge
attaches the code that builds the table; from then on, every commit IceAge makes carries its code.

Before you point IceAge at a catalog other people use, read [Access and secrets](#access-and-secrets).

Everything below was run on 21 December 2026 against the quickstart stack (MinIO, Apache Iceberg
REST fixture 1.10.1, LakeSail 0.8.0, IceAge v0.1.0 at `http://127.0.0.1:18095`) with the demo
seeded, so `raw.orders` exists. The table was created by PyIceberg 0.12.0, with no IceAge involved.

## Result

| Question | Result |
| --- | --- |
| a) IceAge lists a table it did not create, and shows its existing snapshots as history, with no backfill step | **Passed** |
| b) A PR that attaches a code bundle to that table can be opened, checked and merged | **Passed** |
| c) After that merge, the next commits IceAge makes carry code | **Passed** |
| d) PyIceberg and Spark (pyspark through LakeSail's Spark Connect server) still read the table | **Passed** |

Limits found while doing this:

- Snapshots written before adoption have no code, and IceAge does not invent any. They show as
  `UNMANAGED_WRITE`. "Backfill" here means IceAge reads the existing snapshot history; it does not
  reconstruct the code of old commits.
- Other writers keep working after adoption. A later PyIceberg append is accepted by the catalog
  and shows in IceAge as `UNMANAGED_WRITE`. IceAge does not block writers that go around it. To make
  IceAge the only writer, give other tools read-only catalog credentials.
- The first PR compares against `main`'s rows as they are, because `main` has no code to rebuild
  (`baseline: main_snapshot`). Fair control rebuilds start from the second PR.
- The Spark check used `pyspark-client` 4.1.4 against LakeSail 0.8.0. A JVM Spark reader was not
  tried.
- The table above is unpartitioned and has no delete files. IceAge 0.1.1's native (no Spark) path
  wrote partitioned tables without partition values and ignored delete files. Since the fixes in
  [ATTACH_EXISTING.md section 7](ATTACH_EXISTING.md#7-after-the-table-safety-fixes) it writes
  partition values for the standard transforms, applies position deletes, and refuses (instead of
  returning wrong rows) equality deletes, deletion vectors and partition transforms it does not
  implement.

## Steps and output

### 1. A plain Iceberg table with history (outside IceAge)

[`create_legacy.py`](#scripts) creates `legacy.orders_daily` in the `site-a` catalog with PyIceberg
and makes three appends:

```text
$ python create_legacy.py
snapshot 3858206842826659018 parent None op append
snapshot 2603464945621676485 parent 3858206842826659018 op append
snapshot 8712970611941406525 parent 2603464945621676485 op append
rows 3
```

### 2. (a) IceAge shows the history as it is

No import or backfill command was run. The table appears in the catalog tree, and:

```text
$ iceage --api-url http://127.0.0.1:18095 log legacy.orders_daily
Commit Log for site-a.legacy.orders_daily (hold=false)
  * 8712970611941406525 | op=append | refs=main | code=UNMANAGED_WRITE | signer=-
  * 2603464945621676485 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 3858206842826659018 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
```

The Commits view in the web UI shows the same three snapshots.

### 3. (b) Open a PR that attaches the code, check it, merge it

`pr.json` holds the SQL that builds the table from `raw.orders`:

```json
{"catalog_id": "site-a",
 "title": "Adopt legacy.orders_daily: attach the code that builds it",
 "targets": ["legacy.orders_daily"], "kind": "sql", "entrypoint": "query.sql",
 "version": "1.0.0", "inputs": {"orders": "raw.orders"},
 "code": "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"}
```

```text
$ curl -X POST http://127.0.0.1:18095/api/prs -H "Content-Type: application/json" \
       -H "X-IceAge-Actor: alice" -d @pr.json
PR #3  READY  branch=pr_3  author=alice
  built on main snapshot 8712970611941406525 -> branch snapshot 432898807776524588
  schema diff: none
  rows: base 3, branch 3, EXCEPT ALL diff 0
  baseline: main_snapshot - main has no code attached, so the branch is compared with main's rows as they are.
  guardrails passed: True ; CI: [('iceage-data-ci', 'PASSED')]

$ iceage --api-url http://127.0.0.1:18095 pr approve 3
Approved PR #3 [READY]
$ iceage --api-url http://127.0.0.1:18095 pr merge 3
Merged PR #3 -> main
```

(The PR output above is a summary of the JSON the API returns.) The row diff of 0 shows the
attached code reproduces the rows the table already had.

### 4. (c) Later commits carry code

```text
$ iceage --api-url http://127.0.0.1:18095 log legacy.orders_daily
Commit Log for site-a.legacy.orders_daily (hold=false)
  * 432898807776524588 | op=overwrite | refs=main | code=SIGNED_VERIFIED | signer=5238705bb2c1…
  * 8712970611941406525 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 2603464945621676485 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 3858206842826659018 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
```

A second change (`pr2.json`, version 1.0.1, rounds revenue to cents) went through the same flow,
then a PyIceberg writer appended one row outside IceAge:

```text
PR #4  READY  baseline=main_snapshot  EXCEPT ALL diff 0
Approved PR #4 [READY]
Merged PR #4 -> main
$ python append_after.py
appended; current 4117582057600030439
$ iceage --api-url http://127.0.0.1:18095 log legacy.orders_daily
Commit Log for site-a.legacy.orders_daily (hold=false)
  * 4117582057600030439 | op=append | refs=main | code=UNMANAGED_WRITE | signer=-
  * 3303637244503391714 | op=overwrite | refs=- | code=SIGNED_VERIFIED | signer=5238705bb2c1…
  * 432898807776524588 | op=overwrite | refs=- | code=SIGNED_VERIFIED | signer=5238705bb2c1…
  * 8712970611941406525 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 2603464945621676485 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
  * 3858206842826659018 | op=append | refs=- | code=UNMANAGED_WRITE | signer=-
```

Both IceAge commits carry signed code; the outside append is marked as unmanaged. In a separate run
on the Docker quickstart, `iceage run legacy.orders_daily --branch rerun_check` rebuilt the table
from its attached code onto a branch, and that snapshot carried code version 1.0.0 too.

### 5. (d) Other engines still read it

```text
$ python read_pyiceberg.py
pyiceberg current 4117582057600030439 code none
[{'day': '2026-12-18', 'orders': 2, 'revenue': 400.0}, {'day': '2026-12-19', 'orders': 2, 'revenue': 600.0},
 {'day': '2026-12-20', 'orders': 2, 'revenue': 1000.0}, {'day': '2026-12-21', 'orders': 1, 'revenue': 500.0}]

$ python read_spark.py      # pyspark-client 4.1.4 -> LakeSail 0.8.0
+----------+------+-------+
|       day|orders|revenue|
+----------+------+-------+
|2026-12-18|     2|  400.0|
|2026-12-19|     2|  600.0|
|2026-12-20|     2| 1000.0|
|2026-12-21|     1|  500.0|
+----------+------+-------+
```

PyIceberg loads the table even though snapshots in its history carry IceAge code in Puffin files,
because IceAge does not list its blob type in the table metadata: only the Puffin file's footer
names the code blob. In an earlier measurement (19 December 2026, a fresh table per case), stock PyIceberg 0.12.0 loaded a table whose code blob was named only in the Puffin footer,
and failed to load the same table when `metadata.json` also listed the blob. The fix is merged
upstream as [apache/iceberg-python#4936](https://github.com/apache/iceberg-python/pull/4936); until a
PyIceberg release carries it, IceAge keeps the blob footer-only. In the Docker run, PyIceberg also read the table while `main` pointed at an
IceAge snapshot and saw its `table-code.sha256` summary property.

## Connecting to a hosted Iceberg REST catalog

Tested on 21 December 2026 against Cloudflare Basin Catalog (formerly R2 Data Catalog) with R2
storage. Per-step output is in [results/basin-live.md](results/basin-live.md). Apache Polaris,
AWS Glue's Iceberg REST endpoint and Unity Catalog use the same handshake, but IceAge has **not**
been run against them.

### What IceAge does

Hosted catalogs serve their routes under a prefix that the client learns from the server. The
Iceberg REST spec (`open-api/rest-catalog-open-api.yaml`, path `/v1/config`) says "All REST
clients should first call this route", that `warehouse` is an optional query parameter, and that
the configuration is built "by setting the defaults, then client-provided configuration, and
finally overrides". Every catalog route is `/v1/{prefix}/...`, where `prefix` is "An optional
prefix in the path".

IceAge therefore:

1. Calls `GET {uri}/v1/config?warehouse={warehouse}` once per catalog. The result is cached for
   the life of the server process; editing the catalog's settings starts a new handshake.
2. Merges `defaults` < IceAge's own `uri` and `warehouse` < `overrides`, as the reference Java
   client does (`ConfigResponse.merge`, `RESTSessionCatalog.initialize`).
3. Uses the merged `uri` and `prefix` for every route, so requests go to
   `{uri}/v1/{prefix}/namespaces/...`.
4. If `/v1/config` answers 400, 404, 405 or 501, logs a warning with the server's message and
   carries on without a prefix, which is what older test fixtures need. A 401, 403 or 5xx is an
   error. Cloudflare answers 400 "Warehouse name missing in query param for /config route" when no
   warehouse is set, so a missing warehouse shows up in that warning.

### Settings

| IceAge field | What to put there |
| --- | --- |
| `uri` | The catalog's REST URI, without `/v1` |
| `warehouse` | The warehouse name or location the catalog expects. Basin: the Warehouse name |
| `auth_type` | `bearer`, with `auth_config: {"token": "..."}`; or `oauth2_client_credentials` with `token_url`, `client_id`, `client_secret`, `scope` |
| `storage_route_id` | The route IceAge uses to read and write the table's files |
| `sail_remote` | Optional. Leave it empty to have IceAge write data and commit through the REST API itself |

IceAge reads and writes data files, manifests and Puffin code files itself, through the storage
route whose `prefix` is the longest match for the table location. It does not send
`X-Iceberg-Access-Delegation` and does not use credentials the catalog vends, so the route needs
its own S3 credentials.

### Example: Cloudflare Basin Catalog with R2

From Cloudflare's documentation:

- The catalog detail page shows the Catalog URI and the Warehouse name
  ([Basin Catalog, Get started](https://developers.cloudflare.com/basin-catalog/get-started/)).
- Iceberg clients authenticate with an API token "that has both R2 and catalog permissions":
  "Admin Read & Write" to write, "Admin Read only" for query-only clients (same page). The account
  API permission groups are `Workers R2 Data Catalog Write` and `Workers R2 Data Catalog Read`
  ([R2 API tokens](https://developers.cloudflare.com/r2/api/tokens/)).
- S3 credentials come from an API token: the Access Key ID is the token's `id`, and the Secret
  Access Key is "The SHA-256 hash of the API token `value`". The S3 endpoint is
  `https://<ACCOUNT_ID>.r2.cloudflarestorage.com` (same page).
- The region is `auto`; an empty region and `us-east-1` are aliases for it
  ([R2 S3 API](https://developers.cloudflare.com/r2/api/s3/api/)).
- Cloudflare's Trino example sets `s3.region=auto` and `s3.path-style-access=true`
  ([Trino](https://developers.cloudflare.com/basin-catalog/config-examples/trino/)).

Derive the secret from the token value without echoing it:

```bash
R2_SECRET_ACCESS_KEY=$(printf '%s' "$CLOUDFLARE_API_TOKEN" | sha256sum | cut -d' ' -f1)
```

Register the storage route and the catalog (placeholders in angle brackets). The route's
`prefix` is the bucket: Basin puts table data under
`s3://<bucket>/__r2_data_catalog/<uuid>/<uuid>`, not under the warehouse name.

```bash
curl -X POST http://127.0.0.1:18095/api/storage-routes -H 'content-type: application/json' -d '{
  "id": "route-r2", "name": "r2-<bucket>", "scheme": "s3", "prefix": "s3://<bucket>/",
  "provider": "aws_s3",
  "config": {"endpoint": "https://<account_id>.r2.cloudflarestorage.com",
             "region": "auto", "path_style": true, "bucket_name": "<bucket>"},
  "credentials": {"access_key_id": "<token id>", "secret_access_key": "<sha256 of token value>"}
}'

curl -X POST http://127.0.0.1:18095/api/catalogs -H 'content-type: application/json' -d '{
  "id": "basin", "name": "Cloudflare Basin Catalog",
  "uri": "<Catalog URI>", "warehouse": "<Warehouse name>",
  "storage_route_id": "route-r2",
  "auth_type": "bearer", "auth_config": {"token": "<API token value>"}
}'
```

Set `path_style: true`. With `provider: aws_s3` the default is virtual-hosted addressing, and with
a custom endpoint `object_store` then uses the endpoint as given, without the bucket. That only
works if the endpoint already contains the bucket
(`https://<bucket>.<account_id>.r2.cloudflarestorage.com`). The unit test
`r2_style_route_signs_for_region_auto_and_uses_path_style` checks the path-style request and the
`auto` signing region.

### Result against Basin

| Phase | Step | Result |
| --- | --- | --- |
| 1 Read | List namespaces and tables (`/api/catalogs/basin/tree`) | **Passed** |
| 1 Read | Table detail, branches and tags, row preview read from R2 | **Passed** |
| 1 Read | `iceage log` commit history | **Passed** |
| 1 Read | Asset health | **Passed** |
| 2 Write, IceAge commits itself (no Sail) | Open PR (creates namespace, table and branch; writes Parquet, manifests and the Puffin code file to R2) | **Passed** |
| 2 Write, no Sail | Row diff (`EXCEPT ALL` count, added and removed samples) | **Passed** |
| 2 Write, no Sail | Approve, fast-forward merge | **Passed** |
| 2 Write, no Sail | Revert (restores data and code, sets hold) | **Passed** |
| 2 Write, no Sail | Puffin code read back from R2 (`SIGNED_VERIFIED`) | **Passed** |
| 2 Write, through Sail 0.8.0 | SQL PR onto a new table, merge with `CALL lake.system.fast_forward` | **Passed** |
| 2 Write, through Sail 0.8.0 | SQL PR onto an existing table (Sail writes `<table>.branch_<pr>`) | **Failed**, see below |
| — | Sail 0.8.0 reads the tables IceAge wrote, with code files present | **Passed** |
| — | Token and R2 secret absent from IceAge logs and API responses | **Passed** |
| — | GitOps export of a deployment with a bearer catalog | **Passed** after the fix in this branch (it failed before) |

Why the Sail branch write fails: Sail 0.8.0 resolves `iceage_live.orders_daily_sail.branch_pr_5`
by first loading a table `branch_pr_5` in namespace `iceage_live.orders_daily_sail`. It treats the
404 as "not found", and then falls back to the branch, only when the error `type` is
`NoSuchTableException` or `NoSuchNamespaceException`
(`crates/sail-catalog-iceberg/src/provider.rs`, `load_table_result`, tag `v0.8.0`). Basin answers
that lookup with 404 and `"type":"TableActionForbidden"` ("Table not found or action
can_get_metadata forbidden"), so Sail reports `Failed to load table ...: 404` instead. The
spec's 404 for `loadTable` is "NoSuchTableException, table to load does not exist". IceAge does not
work around this. Catalogs without `sail_remote` are not affected.

Limits:

- Sail logged "advertises vended storage credentials, which is not implemented yet" for every Basin
  table, and used the S3 credentials from its environment instead.
- IceAge stores the catalog token and the route secret in its SQLite state database in plain text,
  as it does for every catalog and route. API responses mask them. See
  [Access and secrets](#access-and-secrets) for how to protect them.
- When a PR build fails after Sail has created the PR branch, the branch is left on the table
  (`pr_5` here; removed by hand).

## Access and secrets

- **Dev mode is for local evaluation only.** In the default `ICEAGE_AUTH_MODE=dev_header` there is
  no login: a request without credentials runs as an admin, and the `X-IceAge-Actor` and
  `X-IceAge-Role` headers let a caller claim any name and role. Anyone who can reach the port can
  act as anyone, including approving their own PR under another name. The curl examples above use
  that mode.
- **For shared use, run `ICEAGE_AUTH_MODE=enforced`.** Every API call then needs
  `Authorization: Bearer` with an IceAge API token (`iceage_pat_…`, created under
  `/api/auth/tokens`, each with a role) or the `ICEAGE_BOOTSTRAP_ADMIN_TOKEN` value, and approvals
  are recorded under the token's identity. These are the only two modes: OIDC settings are read
  and shown, but OIDC tokens are not verified in v0.1.
- **IceAge refuses to start in dev mode on a non-loopback address** (such as `0.0.0.0`, which the
  Docker image uses). Set `ICEAGE_AUTH_MODE=enforced`, bind to `127.0.0.1`, or, for local
  evaluation only, set `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1`; with that opt-in IceAge logs a warning at
  startup and again at most every five minutes while requests arrive. The quickstart compose file
  sets the opt-in and publishes its ports on `127.0.0.1` only.
- **Catalog and route secrets are plain text in SQLite** (`$ICEAGE_DATA_DIR/.iceage/state.db`).
  Restrict that file and its volume to the IceAge user, keep it out of shared disks and unencrypted
  backups, give IceAge catalog and storage credentials scoped to the tables it manages, and rotate
  them if the file is exposed.
- **The audit log is an unkeyed SHA-256 chain with no external anchor.** Someone who can write the
  database can rewrite it and recompute the hashes. Export it (`GET /api/audit-events`) and record
  the `head_hash` from `GET /api/audit-events/verify` somewhere IceAge cannot write.
- **v0.1 supports a single IceAge instance.** All state, including the scheduler lease, is in that
  one SQLite file.

## Scripts

All three PyIceberg scripts use the same catalog settings (from inside the quickstart network):

```python
from pyiceberg.catalog import load_catalog
cat = load_catalog("site-a", **{
    "type": "rest", "uri": "http://iceberg-rest:8181",
    "s3.endpoint": "http://minio:9000", "s3.access-key-id": "admin",
    "s3.secret-access-key": "password", "s3.region": "us-east-1", "s3.path-style-access": "true",
})
```

`create_legacy.py`:

```python
import pyarrow as pa
cat.create_namespace("legacy")
schema = pa.schema([("day", pa.string()), ("orders", pa.int64()), ("revenue", pa.float64())])
tbl = cat.create_table("legacy.orders_daily", schema=schema)
for day, orders, revenue in [("2026-12-18", 2, 400.0), ("2026-12-19", 2, 600.0), ("2026-12-20", 2, 1000.0)]:
    tbl.append(pa.table({"day": [day], "orders": [orders], "revenue": [revenue]}, schema=schema))
```

`read_spark.py`:

```python
from pyspark.sql import SparkSession
spark = SparkSession.builder.remote("sc://localhost:50051").getOrCreate()
spark.sql("SELECT * FROM legacy.orders_daily ORDER BY day").show()
```

The PyIceberg scripts ran in a Python container with PyIceberg 0.12.0, and `read_spark.py` inside
the quickstart `sail` container (pyspark-client 4.1.4), both on the `iceage-quickstart_default`
network. Only these two readers were tried; JVM Spark and Trino have not been tested with IceAge.
