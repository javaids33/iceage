# Attaching IceAge to tables that already exist

This page records what happened when IceAge was pointed at Apache Iceberg™ tables, and a bucket,
that it did not create. Every result below was **measured** on 21 December 2026 unless it says
"read from the code" or "not tested". Section 6 lists ideas; nothing there is built.

Sections 1 to 5 are the run against IceAge 0.1.1 (`66e6e2c`). The failures it found on partitioned
tables and on tables with delete files (A6.1, A6.4 to A6.6) were then fixed; [section 7](#7-after-the-table-safety-fixes)
has the re-run and the exact list of what the native path supports, refuses and has not been tested on.

The repeatable version is [`tests/attach_existing/attach_existing.py`](../tests/attach_existing/attach_existing.py)
(see [section 5](#5-the-automated-test)).

## Setup

- IceAge v0.1.1, commit `66e6e2c`, debug build, run natively (`iceage serve --bind 127.0.0.1:18150`)
  with a fresh data directory, against the quickstart infrastructure: MinIO, Apache Iceberg REST
  fixture 1.10.1 (`apache/iceberg-rest-fixture:1.10.1`), LakeSail 0.8.0.
- Writers and readers outside IceAge: PyIceberg 0.12.0 with PyArrow 27.0.0, and
  `pyspark-client` 4.1.4 through LakeSail's Spark Connect server.
- Two IceAge catalog entries pointing at the **same** REST catalog, to compare IceAge's two
  execution paths on the same tables:
  - `site-a`, the quickstart default, with `sail_remote` set (SQL runs on LakeSail);
  - `attach-native`, with no `sail_remote` (IceAge reads and writes Iceberg itself).
- Global guardrail changed to `require_approvals: 1`, `require_independent_approver: true`.
- Transforms came from a local git repository registered in IceAge (`source_type: local`), so they
  could carry quality gates in `manifest.json`.

## 1. The tables, created without IceAge

PyIceberg created namespace `attach_existing` in a new MinIO bucket `attach-existing` (bucket names
cannot contain `_`):

| Table | Layout | History written by PyIceberg | Refs made outside IceAge | Rows at the end |
| --- | --- | --- | --- | --- |
| `orders` | unpartitioned, format v2 | append 6, append 4, overwrite of one day, delete of `status = 'cancelled'` | tag `pre_cleanup`, branch `audit` | 7 |
| `events` | `identity(day)`, format v2 | append 4, append 2, overwrite of one partition, delete of `status = 'cancelled'` | tag `first_load` | 4 |
| `orders_mor_sail` | unpartitioned, `write.delete.mode=merge-on-read` | written by LakeSail: insert 3, `DELETE ... WHERE status='cancelled'` | none | 2 (3 in data files, 1 position delete) |

PyIceberg 0.12 does not write delete files (read from its code: with
`write.delete.mode=merge-on-read` it warns "Merge on read is not yet supported, falling back to
copy-on-write"). Its overwrite and delete rewrote data files instead. The third table was therefore written by LakeSail, which does write a position
delete file (`added-position-delete-files: 1` in the snapshot summary). PyIceberg reads it
correctly (2 rows).

## 2. Results

### Scenario A: existing Iceberg tables in an existing bucket

| # | Check | Result | Evidence |
| --- | --- | --- | --- |
| A2.1 | Lists the existing tables with no import, copy or migration | **PASS** | `GET /api/catalogs/site-a/tree` lists `attach_existing.orders`, `.events` with `snapshot_count: 5`, `code_status: UNMANAGED_WRITE` |
| A2.2 | Shows their history, branches and tags | **PASS** | `iceage log attach_existing.orders` lists all 5 snapshots with `refs=main`, `refs=audit`, `refs=pre_cleanup`; table detail types them `branch`/`tag` correctly |
| A2.3 | Config needed beyond the catalog | **PASS, with a silent gap** | Discovery and history need only the catalog. Reading rows needs a storage route whose `prefix` matches the table location. Before the route was added, the table detail returned `"preview": null` with no error or warning; after `POST /api/storage-routes` for `s3://attach-existing/` the preview showed the same 7 ids as PyIceberg |
| A2.4 | Attaching rewrites no metadata | **PASS** | `metadata-location` of all three tables and the full object listing under each table were identical before and after IceAge listed, opened and logged them |
| A3.1 | Open a PR on an existing table (SQL bundle, LakeSail) | **PASS** | PR #1 on `orders`: branch `pr_1` built, gates `min_rows`, `not_null(id)`, `unique(id)` passed, `base_rows 7, head_rows 7, except_all_count 14` (every amount changed), `comparison.mode: main_snapshot` |
| A3.2 | Same flow with no Spark engine (Python `exec` bundle, `attach-native`) | **PASS** | PR #2 on `orders`: `base_rows 8, head_rows 8, except_all 16`, gates passed |
| A3.3 | Author cannot approve; a second user can | **PASS** | as author: `403 ... self-approval forbidden ... (require_independent_approver is enabled)`; as `bob`: `READY ['bob']` |
| A3.4 | Merge | **PASS** | `MERGED`; `iceage log` shows the new `main` snapshot as `code=SIGNED_VERIFIED` |
| A3.5 | Revert | **PASS** | `reverted_to_snapshot_id` = the snapshot before the merge; PyIceberg reads the old rows (amount sum 378.0 again) |
| A4.1 | PyIceberg reads both tables afterwards | **PASS** | current snapshot, row count and ids as expected after every merge and revert |
| A4.2 | Code blob does not break PyIceberg 0.12 | **PASS** | `statistics` entries for IceAge snapshots have `"blob-metadata": []`; PyIceberg loads and scans the table |
| A4.3 | LakeSail (Spark Connect) reads both tables, including IceAge-written unpartitioned snapshots | **PASS** | `SELECT ... FROM attach_existing.orders VERSION AS OF <IceAge snapshot> WHERE day='2026-12-01'` → `[(101,), (102,)]` |
| A5.1 | A PyIceberg write to `main` while a PR is open is not blocked | **PASS** | `foreign append: main 1064937174730365104 -> 7522970445682607509` |
| A5.2 | IceAge then refuses the stale merge | **PASS** | PR shows `OUT_OF_DATE`; merge → `409 CONFLICT: main on attach_existing.orders has moved since PR #1 was built ... Update the branch, then merge.` |
| A5.3 | The catalog refuses the same fast-forward through `assert-ref-snapshot-id` | **PASS** | The commit IceAge sends, posted directly: `409 CommitFailedException Requirement failed: branch main has changed: expected id 1064937174730365104 != 7522970445682607509`. The refusal in A5.2 came from IceAge's own check before it calls the catalog; a writer landing between that check and the commit was not reproduced |
| A5.4 | `update-branch`, then merge | **PASS** | rebuilt on `7522970445682607509`, merged. The earlier approval was kept across the rebuild |
| A6.1 | Partitioned table, **native path** write | **FAIL** (fixed, [section 7](#7-after-the-table-safety-fixes)) | IceAge's PR branch has one data file with `spec_id 0` and an empty partition tuple (`Record[]`), while spec 0 is `identity(day)`. Full scans work (4 rows). A filter on the partition column fails: PyIceberg `IndexError: list index out of range`; LakeSail `Missing Iceberg partition value for day`. After merging, the same errors hit `main`, and a PyIceberg `delete(day = ...)` on top of it fails the same way. Reverting to the pre-merge snapshot fixed reads |
| A6.2 | Partitioned table, LakeSail path write | **PASS** | PR #4 branch: three files with partition values `2026-12-01/02/03`; filtered reads work in PyIceberg and LakeSail |
| A6.3 | Partitioned table, row diff and gates | **PASS** | Numbers were right on both paths (4 rows each side); the failure in A6.1 is in what IceAge writes, not in what it counts |
| A6.4 | Delete files, row preview and row count | **FAIL (wrong numbers)** (fixed, section 7) | `orders_mor_sail` has 2 live rows. IceAge's preview shows 3, including the deleted `(2, 'cancelled')`; the branch summary says `row_count: 3` |
| A6.5 | Delete files, native PR | **FAIL (wrong numbers, deleted row restored)** (fixed, section 7) | A pass-through `exec` PR reported `base_rows 3, head_rows 3, except_all 0` — "no change" — and passed `unique(id)`. Its branch contained `[(1,'paid'),(2,'cancelled'),(3,'paid')]`. After merge, PyIceberg and LakeSail both returned the deleted row on `main`. Reverted |
| A6.6 | Delete files, LakeSail PR | **FAIL (refused)** (fixed, section 7) | Opening the PR failed with `502 ... LakeSail ExecutePlan failed (Internal error): copy-on-write predicate overwrite is not supported for Iceberg tables with active delete files`. The PR branch `pr_6` was left on the table |
| A6.7 | Equality delete files | **NOT TESTED** | No writer available here produces them. Since the fix the native reader refuses them (section 7) |
| A7 | Revert leaves a property on the table | **INFO** | `table-code.hold=true` stays in the table properties after a revert. Every engine sees it; only IceAge acts on it (it pauses scheduled rebuilds and integration-triggered refreshes, and lowers the asset health score) |

Which steps need LakeSail: only building a `sql` bundle (and `sql_assert` gates, SQL hooks, SQL
preview, per [EXECUTION.md](EXECUTION.md)). Discovery, history, `exec` builds, built-in gates, row
diff, approvals, merge and revert all ran on `attach-native`, which has no Spark engine.

### Other things found while running Scenario A

- **The scheduler starts writing after the first merge.** A merged bundle with `inputs` is rebuilt
  whenever an input's snapshot changes; no `schedule` is needed. In this run the `events` bundle
  read its own target (`inputs: {"src": "attach_existing.events"}`), so each rebuild changed its
  own input and triggered the next one:
  `scheduler tick catalog=attach-native committed=["attach_existing.events (inputs_changed)"]` at
  20:01:06 and again at 20:01:47, multiplying `amount` by 1.1 each time, until a revert set
  `table-code.hold=true`. IceAge does not refuse a bundle whose input is its own target.
- **Revert without a snapshot id goes back one IceAge commit, not to before the PR.** In that state,
  `revert` returned to the first scheduler run's snapshot (the nearest earlier snapshot with code),
  not to the pre-PR snapshot. `revert` with `{"snapshot_id": "2178314531057516495"}` restored it.
- **Tags appear in the catalog tree's `branches` list** (`"branches": ["first_load", "main"]`). The
  table detail and `iceage log` type them correctly.

### Scenario B: a bucket of plain Parquet files

| Check | Result | Evidence |
| --- | --- | --- |
| IceAge adopts Parquet files in place (register-table, `add_files` or similar) | **NO SUCH FEATURE** | No API route or CLI command does it. `IcebergRestClient::register_table` exists but is only called from a unit test (read from the code) |
| IceAge's `object_store` integration | **PASS, but it copies** | Integration on `s3://attach-existing/plain_parquet/` → `SUCCEEDED, rows_ingested 3`. The new table's only data file is `s3://warehouse/attach_existing/from_parquet_copy/data/<snapshot>-<uuid>.parquet`: a new copy in the catalog's warehouse bucket, not the original files |
| PyIceberg `add_files` as the path in | **PASS** | `create_table` + `add_files([...part-0.parquet, ...part-1.parquet])`: 3 rows, the table's files are exactly the original paths. IceAge then lists it like any other existing table (1 snapshot, preview 3 rows) |

So: to bring plain Parquet in without copying, register it with PyIceberg's `add_files` (or Spark's
`add_files` procedure, not tried here), then attach IceAge as in Scenario A. The files must match
the table's schema.

### Scenario C: Cloudflare Basin Catalog with R2 (steps 1, 2 and 4)

Run with a separate IceAge on port 18151 started with `--state-db :memory:`, so the catalog token
and R2 keys registered in IceAge were never written to disk. Namespace `attach_existing_r2`,
dropped (tables purged) at the end.

| Check | Result | Evidence |
| --- | --- | --- |
| PyIceberg writes on Basin: appends, overwrite, delete, tag, partitioned and unpartitioned | **PASS** | 5 snapshots per table, `rows 3` each |
| IceAge lists both tables, history and refs | **PASS** | `snapshots 5`, refs `first_load` (tag), `main` (branch), `UNMANAGED_WRITE` |
| Row preview read from R2 matches PyIceberg | **PASS** | ids `[1, 4, 10]` for both tables |
| Attaching rewrites no metadata | **PASS** | hash of `metadata-location` identical before and after |
| PyIceberg reads after attaching | **PASS** | same current snapshots and rows |
| PR flow, foreign writes, partition and delete checks on Basin | **NOT TESTED** | out of scope for this run; [ADOPTING.md](ADOPTING.md) has earlier PR runs on Basin |

## 3. What this means for the claims

(As measured on 0.1.1. With the fixes in section 7, the partitioned-table and position-delete
failures below no longer happen.)

- **"Works on the Iceberg tables you already have."** True for listing, history, refs, row
  previews and review of unpartitioned copy-on-write tables, on both paths, and on Basin for
  reading. Not true for:
  - partitioned tables on the native path: a merged PR makes partition-filtered reads fail in
    PyIceberg and LakeSail (A6.1);
  - merge-on-read tables: the native path reports wrong counts and can put deleted rows back
    (A6.4, A6.5); the LakeSail path refuses them (A6.6).
- **"Spark, Trino and the rest keep working on them like before."** Held for PyIceberg and LakeSail
  on unpartitioned tables, and on partitioned tables written through LakeSail. Broken for both
  readers after a native-path merge on a partitioned table (A6.1). JVM Spark and Trino were not
  tested.
- **"Revert data and code together."** Revert did restore data and code each time, including
  making the partitioned table readable again. Two caveats: without a snapshot id it goes back
  only to the previous IceAge commit, which may be a scheduler run (section 2); and it leaves
  `table-code.hold=true` on the table.

## 4. Exact configuration used

IceAge (shell variables; the quickstart's MinIO user and password are in
`docker-compose.quickstart.yml`):

```bash
export ICEAGE_DATA_DIR=$(mktemp -d)
export ICEAGE_CATALOG_A_URI=http://127.0.0.1:18181 ICEAGE_S3_ENDPOINT=http://127.0.0.1:19000
export ICEAGE_SAIL_REMOTE=sc://127.0.0.1:15051 ICEAGE_POLYGLOT_SANDBOX=dev_fallback
export AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... AWS_REGION=us-east-1
iceage serve --bind 127.0.0.1:18150
```

Then, through the API:

```bash
# 1. Route for the bucket the tables live in (without it, previews are silently empty)
curl -X POST $API/api/storage-routes -H 'content-type: application/json' -d '{
  "id": "route-attach", "name": "minio-attach-existing", "scheme": "s3",
  "prefix": "s3://attach-existing/", "provider": "minio",
  "config": {"endpoint": "http://127.0.0.1:19000", "region": "us-east-1",
             "bucket_name": "attach-existing", "allow_http": true, "path_style": true},
  "credentials": {"access_key_id": "<key>", "secret_access_key": "<secret>"}}'

# 2. Optional: the same catalog without Spark Connect, to use the native path
curl -X POST $API/api/catalogs -H 'content-type: application/json' -d '{
  "id": "attach-native", "name": "same REST catalog, no Spark Connect",
  "uri": "http://127.0.0.1:18181", "warehouse": "s3://warehouse/",
  "storage_route_id": "route-attach", "auth_type": "none"}'

# 3. A signing key (PRs are refused without one) and one independent approval
iceage --api-url $API keys generate --label attach-test
curl -X PUT $API/api/guardrails -H 'content-type: application/json' -d '{
  "id": "guardrail-global", "scope": "global", "require_signed_bundle": true,
  "require_active_signer": false, "require_gates_pass": true,
  "schema_change_policy": "require_approval", "max_row_delta_percent": null,
  "require_git_clean": false, "max_branch_age_hours": 24,
  "require_approvals": 1, "require_independent_approver": true}'

# 4. A git repository with the transform and its gates, then a PR from it
curl -X POST $API/api/git-repos -H 'content-type: application/json' \
  -d '{"name": "attach-transforms", "source_type": "local", "location": "<path>", "default_branch": "main"}'
curl -X POST $API/api/git-repos/attach-transforms/open-pr -H 'content-type: application/json' \
  -H 'X-IceAge-Actor: alice' \
  -d '{"git_ref": "main", "subpath": "orders_sql", "catalog_id": "site-a", "title": "Uplift amounts (SQL)"}'
```

`orders_sql/manifest.json` and `query.sql`:

```json
{"name": "orders_uplift_sql", "version": "1.0.0", "kind": "sql", "target": "attach_existing.orders",
 "entrypoint": "query.sql", "inputs": {"src": "attach_existing.orders"},
 "gates": [{"check": "min_rows", "value": 1}, {"check": "not_null", "column": "id"},
           {"check": "unique", "column": "id"}]}
```

```sql
SELECT id, day, status, ROUND(amount * 1.1, 2) AS amount FROM {{src}}
```

The `exec` variants used `"kind": "exec", "runtime": "python", "protocol": "jsonl"`, an
`output_schema`, and a `run.py` that reads `$IN_DIR/src.jsonl` and prints JSON lines. Gates cannot
be set on `POST /api/prs` (the inline route passes none), which is why the PRs came from git.

## 5. The automated test

[`tests/attach_existing/attach_existing.py`](../tests/attach_existing/attach_existing.py) repeats
the core of Scenario A in a fresh namespace `attach_<8 hex>` (`--ns-prefix` changes the prefix) and
drops it at the end:

```bash
python -m venv .venv && .venv/bin/pip install -r tests/attach_existing/requirements.txt
export AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=...       # object store credentials
python tests/attach_existing/attach_existing.py --api http://127.0.0.1:18150 \
  --probe-limits --spark-remote sc://127.0.0.1:15051 --sail-catalog site-a
```

It was run against an IceAge started natively on the host, as in [section 4](#4-exact-configuration-used).
The script registers a temporary git repository on this machine with `source_type: local`, so
IceAge must be able to read that path: an IceAge inside Docker cannot, unless the temp directory is
mounted into the container at the same path. If IceAge sees the catalog and object store at other
addresses, pass them with `--iceage-catalog-uri` and `--iceage-s3-endpoint`.

It needs an IceAge that can run Python `exec` bundles. It adds a storage route, a catalog and a git
repository named after the run's namespace and deletes them at the end; it generates a signing key
if there is no active one (and leaves it); and it sets the global guardrail to one independent
approval for the run, restoring the old one at the end. Use a test instance. It exits non-zero if a
core check fails or a probe reports `UNSAFE`. The PR it runs attaches code to a summary table
(`daily`) built from `orders`, not to a table that reads itself, so the scheduler does not rebuild
it. No probe uses a bundle that reads its own target, because IceAge refuses one when the PR is
opened. The delete-file probe copies `events_mor_src` into `events_mor` (both have the same position
delete), merges, and reverts straight away (the revert sets `table-code.hold=true`, which stops the
scheduler rebuilding it).

`--probe-limits` runs the table-layout probes. Each reports `SUPPORTED` (the right rows in IceAge,
PyIceberg and LakeSail), `REFUSED` (a clear error and nothing written or left behind) or `UNSAFE`
(wrong data or a leaked branch). `--spark-remote` is needed to create position deletes;
`--sail-catalog` names an IceAge catalog that runs SQL on LakeSail, for the LakeSail-path probes.

Its run against 0.1.1, before the fixes, when the probes still reported `KNOWN LIMIT` (trimmed):

```text
[PASS] A2 discovers existing tables without import: tree lists ['attach_ea2a7524.daily', 'attach_ea2a7524.events', 'attach_ea2a7524.orders']
[PASS] A2 shows history, branches and tags: 5 snapshots, refs {'audit': ('branch', …), 'first_load': ('tag', …), 'main': ('branch', …)}
[PASS] A2 attaching rewrites no metadata: metadata locations unchanged
[PASS] A3 quality gates pass on the PR: status AWAITING_REVIEW, gate failures []
[PASS] A3 a failing gate is reported (control PR): status CHECKS_FAILING, gate failures ['attach_ea2a7524.daily: min_rows(100)']
[PASS] A3 row diff is right (stale 2026-12-09 row removed, nothing else): base 4 head 3 EXCEPT ALL 1
[PASS] A4 code file is registered but its blob is not listed in metadata.json (PyIceberg 0.12 rule): statistics entries [(1885748495506958493, []), (751678044110746444, [])]
[PASS] A5 merge of the stale PR is refused: HTTP 409 Conflict: main on attach_ea2a7524.daily has moved since PR #9 was built …
[PASS] A5 catalog rejects the same fast-forward with assert-ref-snapshot-id: HTTP 409
[PASS] A3 author cannot approve own PR: HTTP 403 Forbidden: self-approval forbidden …
[PASS] A3 merge fast-forwards main; PyIceberg reads the result: rows [('2026-12-01', 1, 11.0), ('2026-12-02', 1, 40.0), ('2026-12-03', 1, 50.0)]
[PASS] A3 revert restores the pre-merge snapshot: reverted to 520440479230983603, main 520440479230983603, hold=true
[KNOWN LIMIT] L1 native write to a partitioned table leaves files without partition values: files [(0, 'Record[]')]; PyIceberg filter day='2026-12-01' -> IndexError: list index out of range
[KNOWN LIMIT] L2 native path ignores delete files: 1 position delete(s); PyIceberg main ids [1, 3]; IceAge diff base_rows 3 head_rows 3 EXCEPT ALL 0; pass-through PR branch ids [1, 2, 3]
```

All 21 core checks passed; both limits reproduced. Section 7 has the run after the fixes.

## 6. Ideas (not built)

(The first two ideas of the earlier list, refusing or supporting partitioned writes and delete
files, and cleaning up after a failed LakeSail build, are built now: see section 7.)

- Warn when a table's location matches no storage route. Since the fixes the table detail returns
  the storage error in `preview_error` instead of a silent `"preview": null`, but the tree and the
  catalog list still say nothing.
- Equality deletes and deletion vectors: apply them in the native reader instead of refusing.
- Refuse, or require a schedule for, bundles that list their own target as an input.
- Offer an `add_files`-style registration for plain Parquet so it can be adopted without a copy.

## 7. After the table-safety fixes

Measured on 21 December 2026 with a debug build of branch `fix/table-safety` (on top of `66e6e2c`),
run natively on port 18190 with a fresh data directory, against the same quickstart
infrastructure (Iceberg REST fixture 1.10.1, MinIO, LakeSail 0.8.0) and PyIceberg 0.12.0.

### What the native path does now

"Native path" is IceAge reading and writing Iceberg itself: every catalog without `sail_remote`, and
on every catalog the inputs of `exec` and `wasm` bundles, built-in gates without LakeSail, row
diffs without LakeSail, table previews, the health check, LTS channels and integrations.

**Reads** (previews, row counts, inputs of `exec`/`wasm` bundles, native gates and row diffs):

| Snapshot has | What happens |
| --- | --- |
| No delete files | Read as before |
| Position delete files (Parquet), format v2 | **Applied.** A delete applies to the data file it names when the data file's data sequence number is not greater than the delete file's, as the Iceberg spec says |
| Equality delete files | **Refused** with `422 UNSUPPORTED_TABLE`: "... cannot be read natively at snapshot ...: it has N equality delete file(s) (merge-on-read); IceAge's native reader can't apply them yet, so it refuses rather than return rows that were deleted. Run compaction first ..., or read the table through a Spark Connect engine ..." |
| Deletion vectors (format v3, Puffin) | **Refused**, same message |
| Data or delete files not in Parquet (ORC, Avro) | **Refused** |
| Table format version 3 or later | **Refused** before any manifest is read: "... is Iceberg format v3; IceAge's native reader supports up to v2 ..." |

**Which schema.** A read of `main` uses the table's current schema, as Iceberg Java does, so a
rename made after the last snapshot is what readers (and a pass-through PR) see. A tag or a snapshot
id is read with the schema that snapshot was written with. Other branches are also read with their
snapshot's schema, unlike Java (which uses the current schema for every branch): IceAge writes a PR
branch with its own shape and keeps the current schema on `main`'s, so the current schema would hide
the columns a PR adds.

**Columns.** Top-level columns are matched by **Iceberg field id** when the Parquet file carries
field ids (IceAge, Spark, PyIceberg and LakeSail all write them), so a renamed column keeps its
values and a column that was dropped and added again under the same name reads as NULL in files
written before the drop. For a file without field ids, columns are matched by name only if no column
of the table's schema history was renamed or dropped and re-added under that name; otherwise the read
is refused, because a name match could return another column's values. A value that does not fit the
schema's type is an error, not a silent NULL.

**Nested columns** (struct, list, map) are not mapped field by field. A nested column is read only
when its structure in the file is exactly the schema's (same child names in the same order, same
field ids, same primitive types); if a nested field was renamed, added, dropped, reordered or
promoted since the file was written, the read is **refused**. A file that lacks a nested column
reads it as a NULL of the column's type. The 32-bit and 64-bit offset forms of a type (`string` and
`large_string`, `binary` and `large_binary`, `list` and `large_list`) count as the same, so the
nested columns PyIceberg writes are read (unit test on a file PyIceberg 0.12 wrote).

The reader opens the delete manifests first, then the data manifests one at a time, and loads a
position delete file only when a data file it may apply to is read (using the delete file's
`referenced_data_file` or `file_path` bounds when the writer recorded them). A preview with a row
limit stops at the first data files that fill it.

The table detail returns the error in `preview_error` (shown in the UI's preview tab) instead of a
preview.

**Row counts.** A row count IceAge takes from a snapshot summary (branch summaries, the catalog tree,
the health check's row-count anomaly) is `total-records` only when the summary records
`total-delete-files` as 0; otherwise the count is **empty (unknown)**. `total-records` minus
`total-position-deletes` would be wrong after compaction leaves position deletes pointing at rows
that no longer exist, and a summary without delete totals proves nothing: Spark and PyIceberg carry
totals forward only when the parent snapshot had them, so a merge-on-read delete on top of a snapshot
written by IceAge 0.1.1 (which wrote no delete totals) has `total-records` but no
`total-delete-files`. Snapshots IceAge writes now record the delete totals as 0. The health check
stops its row-count history at the first snapshot whose count is unknown, so tables whose history
was written by 0.1.1 show a shorter history.

The row-delta guardrail (`max_row_delta_percent`) always gets an exact base count for an existing
table: from the summary when there are no delete files, else counted from the manifests and position
delete files (each deleted position counted once, only when it is inside a live data file), else
(equality deletes, deletion vectors) by `SELECT COUNT(*) ... VERSION AS OF` on LakeSail. When none
of these can count the rows, opening the PR or the scheduled rebuild fails with the reason, and an
integration skips rebuilding that downstream view (with a warning alert) while still rebuilding the
others, instead of evaluating the guardrail against a guess. The guardrail never passes or blocks a
change on an unknown count.

**Writes** (native PR builds, scheduled rebuilds, LTS channels, integrations): a native write
replaces every row of the branch, so delete files of the snapshot it replaces do not carry over and
the rows written are the ones the transform returned. Data files are written with the table's
**default** partition spec, one Parquet file per partition tuple, with the spec id and tuple in the
manifest:

| Partition transform | Source column types | Native write |
| --- | --- | --- |
| `identity` | boolean, int, long, float, double, date, timestamp, timestamptz, string | **Supported** |
| `year`, `month`, `day` | date, timestamp, timestamptz | **Supported** |
| `hour` | timestamp, timestamptz | **Supported** |
| `bucket[N]` | int, long, date, timestamp, timestamptz, string | **Supported** (Murmur3 as in the spec; checked against the spec's test vectors) |
| `truncate[W]` | int, long, string | **Supported** (integer truncation wraps at the type's minimum, as Iceberg Java does) |
| `void` | the types above | **Supported** (null) |
| any transform | decimal, binary, fixed, uuid, time, `timestamp_ns`, nested columns | **Refused** |
| `truncate` on decimal or binary, `bucket` on decimal, binary, uuid or time | | **Refused** |
| any other transform name | | **Refused** |
| any spec, a table (or write) with a struct, list or map column at any depth | | **Refused** (nested types are not supported for native writes yet; the error names the column) |
| any spec, table format v1, or v3 or later | | **Refused** (the native writer writes format v2 metadata; for v1, upgrade the table to v2 first) |

A refusal (`422 UNSUPPORTED_TABLE`, "... is partitioned (spec N) and IceAge's native writer cannot
write it: ... Nothing was written. ...") happens before the schema update, before any file is
written and before the branch exists. This holds on every write path: PR and scheduled builds
(through the catalog bridge, which decides between LakeSail and the native writer from the table as
it is before changing anything), LTS channel backports (same bridge) and integrations (overwrite
goes through the bridge; a native append reads the existing rows, checks the combined rows, then
writes). A unit test checks that the table metadata is byte-identical after each kind of refusal.

The native commit carries `assert-ref-snapshot-id` for the branch it replaces (with no snapshot id
when the branch is new, so the commit fails if someone creates it first) and `assert-table-uuid`, so
a concurrent commit makes the catalog refuse the write instead of being overwritten.

**Current schema.** A native write to a branch other than `main` does not change the table's
current schema: if its shape is new it adds a schema (asserting the table's last assigned field id)
and records that schema's id on its snapshot. A write to `main` makes its shape the current schema.
LakeSail writes with the current schema, so on the LakeSail path IceAge makes the written shape
current first. Until that write finishes, readers of `main` (and other writers) therefore see the
PR's columns as the current schema. After a LakeSail branch write, and after any write that fails, IceAge sets the
current schema back only if that write changed it, with a commit that asserts it is still the one
the write set. If anyone changed the schema in the meantime (a rename, or a wider schema from
another writer), that change is kept and a warning is logged. IceAge writes to one table are
serialized within the IceAge process (native writes, LakeSail-path writes and connector appends),
so two IceAge builds do not undo each other; writers outside
that process are covered only by the commit assertions. Unit tests cover a rename and a widening
that land while a branch write is committing.

**LakeSail path:** when the snapshot a LakeSail-path write would replace has delete files (LakeSail
0.8 refuses to overwrite those), IceAge writes it with the native writer instead, which is correct
for the reason above. Otherwise LakeSail writes with the table's own partition spec, so IceAge does
not apply its native partition-spec check there; it checks only the format version (v3 or later is
refused) before aligning the schema.

**Branches IceAge creates and drops.** PR numbers are reserved in IceAge's state database before
the build, so two PRs opened at the same time never share a number or a `pr_<n>` branch. A PR builds
on a generated branch (`pr_<n>`, or `try_<sha>` for an A/B trial) only if no target already has
that branch. A taken `pr_<n>` is skipped and the PR gets the next free number (up to 50 in a row,
then `409`); a taken `try_<sha>` (for example a second A/B trial of the same bundle) is refused with
`409`. Updating a PR's branch drops its old branch and refuses with `409` if the branch is still
there.

When a build fails, IceAge drops only what that build made, identified by snapshot id, never by
branch name alone: the snapshot it wrote on each table, or, when a LakeSail write failed after
LakeSail created the branch, the snapshot LakeSail branched from. A failed native write creates no
branch (the branch and its snapshot are one commit), so nothing is dropped for it; a branch found
there belongs to someone else. Each drop asserts the branch still points at that snapshot, so a
branch someone else created or moved in the meantime is kept. This applies to both paths.

**Snapshots already merged with IceAge 0.1.1.** A partitioned table that received a native write
from 0.1.1 keeps those snapshots as written: spec id 0 and an empty partition tuple. Engines that
read them by partition can still fail until the table's data is rewritten (a new IceAge build of the
table, or the engine's `rewrite_data_files`).

**Not tested:** equality deletes and deletion vectors against a real writer (no writer here produces
them; the refusal is covered by a unit test); JVM Spark or Trino reading IceAge-written partitioned
files; native reads of format v1 tables (their legacy `partition-spec` field is parsed; native writes
to v1 tables are refused, see above; not run); nested columns against a live engine (one data file
PyIceberg 0.12 wrote is read in a unit test); the LakeSail-path schema undo against a live LakeSail
(mock catalog only); tables whose partition spec has evolved (a native write replaces every row, so its snapshot only has files in the current
default spec; reading older snapshots that mix specs was not run).

### Probe run

`attach_existing.py --probe-limits --spark-remote sc://127.0.0.1:15051 --sail-catalog site-a
--ns-prefix tsafe_ --bucket tsafe-attach` (trimmed; the 21 core checks all passed again):

```text
[SUPPORTED] L1 native write to a partitioned table (identity(day)): branch and merged main: files [(0, 'Record[2026-12-01]'), (0, 'Record[2026-12-02]'), (0, 'Record[2026-12-03]')] (default spec 0); filter day='2026-12-01' expected [101]: PyIceberg branch [101], LakeSail branch [101]; merge MERGED: PyIceberg main [101], LakeSail main [101]; reverted
[REFUSED] L1b native write with an unsupported partition source (identity on decimal): HTTP 422 {"error": "Unsupported table layout: tsafe_fffb302b.events_dec is partitioned (spec 0) and IceAge's native writer cannot write it: partition field \"amt\" is derived from column \"amt\" of type \"decimal(10, 2)\", which is not supported as a partition source. …; table metadata unchanged, refs ['main']
[SUPPORTED] L2 native path on a table with position deletes: preview, row count, diff, PR, merge: 1 position delete(s); PyIceberg ids [1, 3]; IceAge preview [1, 3], main row_count None; diff base_rows 2 head_rows 2 EXCEPT ALL 0; PR branch ids [1, 3]; merge MERGED: main PyIceberg [1, 3], LakeSail [1, 3]; reverted
[SUPPORTED] L2s LakeSail-path PR on a table with position deletes: PR #6 AWAITING_REVIEW; branch ids [1, 3] (PyIceberg main [1, 3]); diff base_rows 2 head_rows 2 EXCEPT ALL 0
[REFUSED] L3 failed LakeSail-path build cleans up its branch: HTTP 502 {"error": "Execution error: LakeSail ExecutePlan failed (Internal error): attribute ObjectName([Identifier(\"no_such_column\")]) …; new pr_* branches left on orders: []
[NOT TESTED] L4 equality delete files: no writer here produces them; the native reader refuses them (unit test scan_refuses_equality_deletes)
```

In L2, `main row_count None` is the table detail's branch summary, taken from the snapshot summary,
which is unknown because the snapshot has a delete file; the PR's `base_rows 2` is the exact count.

The server log showed the two mechanisms at work: `tsafe_fffb302b.events_mor: the snapshot this
write replaces has delete files; writing natively instead of through LakeSail` (L2s) and
`build failed: dropped branch pr_7 from tsafe_fffb302b.orders` (L3: the gate failed after the branch
was written).

A second run checked the other transforms: a PyIceberg table `src` (id long, ts timestamp, d date,
name string; five rows including nulls and 1969 values) copied by native PRs into
`tx` (`day(ts)`, `bucket[4](id)`, `truncate[3](name)`, `month(d)`) and `ty` (`hour(ts)`, `year(d)`,
`identity(d)`). For six filters (a day and an hour of `ts`, `id = 3`, `name = 'alpine'`,
`d = 2025-01-15`, a month of `d`), PyIceberg on the PR branch, LakeSail on the PR branch and
PyIceberg on `src` returned the same ids, for both tables. Example partition tuples written:
`Record[20788, 0, alp, 682]`, `Record[-1, 3, gam, -1]`, `Record[498935, 56, 20787]`,
`Record[None, None, None]`.
