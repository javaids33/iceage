# Adopting an existing Iceberg table

You do not have to create tables through IceAge. Point IceAge at the Iceberg REST catalog you
already use and it reads the history that is already in the table metadata. The first PR you merge
attaches the code that builds the table; from then on, every commit IceAge makes carries its code.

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
because IceAge does not list its blob type in the table metadata (see the parent repo's
`docs/INTEROP.md`). In the Docker run, PyIceberg also read the table while `main` pointed at an
IceAge snapshot and saw its `table-code.sha256` summary property.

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

The scripts ran in the parent repo's `exectable-demo` image (PyIceberg 0.12.0) and inside the
quickstart `sail` container (pyspark-client 4.1.4), both on the `iceage-quickstart_default` network.
