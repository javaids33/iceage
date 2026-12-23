"""Stats honesty audit, with PRODUCER credentials: are the manifest stats true to the rows?

Usage: AWS_SECRET_ACCESS_KEY=.. python audit.py CATALOG_URI S3_ENDPOINT NAMESPACE OUT.json
For every live data file of every table: record count, null counts, and lower/upper bounds against
the real min/max of the Parquet rows (columns matched by Iceberg field id).
"""
import json
import os
import sys

import pyarrow.compute as pc
import pyarrow.parquet as pq
from pyarrow import fs as pafs
from pyiceberg.catalog import load_catalog
from pyiceberg.conversions import from_bytes
from pyiceberg.types import StringType

uri, s3, ns, out = sys.argv[1:5]
PROMOTED = []


def dec(ftype, raw):
    # After a type promotion (int->long, float->double) older files keep bounds in the write type.
    try:
        return from_bytes(ftype, raw)
    except Exception:
        from pyiceberg.types import FloatType, IntegerType
        old = {8: None, 4: IntegerType() if "long" in str(ftype) else FloatType()}.get(len(raw))
        PROMOTED.append(str(ftype))
        return from_bytes(old, raw)

cat = load_catalog("audit", **{"type": "rest", "uri": uri, "s3.endpoint": s3, "s3.region": "us-east-1",
                               "s3.access-key-id": "admin",
                               "s3.secret-access-key": os.environ["AWS_SECRET_ACCESS_KEY"]})
s3fs = pafs.S3FileSystem(access_key="admin", secret_key=os.environ["AWS_SECRET_ACCESS_KEY"],
                         endpoint_override=s3.replace("http://", ""), scheme="http", region="us-east-1")
report = {"files": 0, "columns_checked": 0, "mismatches": [], "absent_bounds": [], "truncated_ok": 0}
for (_, name) in cat.list_tables(ns):
    tbl = cat.load_table(f"{ns}.{name}")
    snap = tbl.current_snapshot()
    if snap is None:
        continue
    schema = tbl.metadata.schema()
    for m in snap.manifests(tbl.io):
        for e in m.fetch_manifest_entry(tbl.io, discard_deleted=True):
            df = e.data_file
            if df.content.value != 0:
                continue
            report["files"] += 1
            t = pq.read_table(df.file_path.replace("s3://", ""), filesystem=s3fs)
            if t.num_rows != df.record_count:
                report["mismatches"].append({"table": name, "file": df.file_path[-40:], "what": "record_count",
                                             "manifest": df.record_count, "rows": t.num_rows})
            by_id = {}
            for i, field in enumerate(t.schema):
                fid = (field.metadata or {}).get(b"PARQUET:field_id")
                if fid is not None:
                    by_id[int(fid)] = t.column(i)
            for f in schema.fields:
                col = by_id.get(f.field_id)
                if col is None:
                    continue
                report["columns_checked"] += 1
                nulls = col.null_count
                mn = (df.null_value_counts or {}).get(f.field_id)
                if mn is not None and mn != nulls:
                    report["mismatches"].append({"table": name, "col": f.name, "what": "null_count", "manifest": mn, "rows": nulls})
                lo_raw, hi_raw = (df.lower_bounds or {}).get(f.field_id), (df.upper_bounds or {}).get(f.field_id)
                if nulls == len(col):
                    continue
                if lo_raw is None or hi_raw is None:
                    report["absent_bounds"].append({"table": name, "col": f.name})
                    continue
                lo, hi = dec(f.field_type, lo_raw), dec(f.field_type, hi_raw)
                mm = pc.min_max(col)
                tmin, tmax = mm["min"].as_py(), mm["max"].as_py()
                if hasattr(tmin, "toordinal"):  # dates: Iceberg stores days since epoch
                    import datetime as dt
                    epoch = dt.date(1970, 1, 1)
                    tmin, tmax = (tmin - epoch).days, (tmax - epoch).days
                if isinstance(f.field_type, StringType):
                    exact = lo == tmin and hi == tmax
                    sound = lo <= tmin and hi >= tmax
                    if not sound:
                        report["mismatches"].append({"table": name, "col": f.name, "what": "string bounds unsound",
                                                     "manifest": [lo, hi], "rows": [tmin, tmax]})
                    elif not exact:
                        report["truncated_ok"] += 1
                elif lo != tmin or hi != tmax:
                    report["mismatches"].append({"table": name, "col": f.name, "what": "bounds",
                                                 "manifest": [lo, hi], "rows": [tmin, tmax]})
report["bounds_in_pre_promotion_type"] = len(PROMOTED)
json.dump(report, open(out, "w"), indent=1, default=str)
print(json.dumps({k: (len(v) if isinstance(v, list) else v) for k, v in report.items()}))
