"""Build a table card per case from what the CONSUMER can see: catalog metadata (reader creds),
the watcher's own profile store, and (condition A only) the watcher's verdict.

Usage: python card.py CATALOG_URI S3 READER_CREDS RUN_DIR
Writes RUN_DIR/cards/<case>.A.json (with watcher verdict) and <case>.B.json (metadata only).
The producer's event log is used only to pick WHICH snapshot to judge; none of its text goes in.
"""
import json
import os
import sqlite3
import statistics
import sys

from pyiceberg.catalog import load_catalog

uri, s3, creds_path, run = sys.argv[1:5]
creds = json.load(open(creds_path))
cat = load_catalog("theirs", **{"type": "rest", "uri": uri, "s3.endpoint": s3, "s3.region": "us-east-1",
                                "s3.access-key-id": creds["access_key"], "s3.secret-access-key": creds["secret_key"]})
db = sqlite3.connect(os.path.join(run, "profiles.sqlite"))
events = [json.loads(l) for l in open(os.path.join(run, "events.jsonl"))]
verdicts = [json.loads(l) for l in open(os.path.join(run, "verdicts.jsonl")) if '"decision"' in l]
os.makedirs(os.path.join(run, "cards"), exist_ok=True)
CONTRACT = {"used_columns": ["payment_id", "day", "amount", "fee", "currency", "status"], "key": "payment_id",
            "note": "Written by the consumer. Describes what the consumer's own tables read from this table."}


def target(case):
    ev = [e for e in events if e.get("case") == case and e.get("snapshot_id")]
    ch = [e for e in ev if e["kind"] == "change"]
    return (ch[0] if ch else ev[-1])["snapshot_id"]


def col_summary(files):
    out = {}
    for f in files:
        for c, s in f["cols"].items():
            d = out.setdefault(c, {"lower": [], "upper": [], "nulls": 0, "records": 0})
            if s.get("lower") is not None:
                d["lower"].append(s["lower"])
            if s.get("upper") is not None:
                d["upper"].append(s["upper"])
            d["nulls"] += s.get("nulls") or 0
            d["records"] += f["records"]
    res = {}
    for c, d in out.items():
        r = {"min_lower": min(d["lower"]) if d["lower"] else None, "max_upper": max(d["upper"]) if d["upper"] else None,
             "files_without_bounds": sum(1 for f in files if (f["cols"].get(c) or {}).get("lower") is None),
             "null_fraction": round(d["nulls"] / d["records"], 3) if d["records"] else None}
        if d["upper"] and all(isinstance(x, (int, float)) for x in d["upper"]):
            r["median_file_upper"] = statistics.median(d["upper"])
        res[c] = r
    return res


for case in sorted({e["case"] for e in events if e.get("case")}):
    tbl = cat.load_table(f"theirs.{case}")
    md = tbl.metadata
    sid = target(case)
    own = {e["snapshot_id"] for e in events if e.get("case") == case and e.get("snapshot_id")} | {s.snapshot_id for s in md.snapshots}
    tv = [v for v in verdicts if v["table"] == case and (v["snapshot_id"] in own or v["op"] == "ref-moved")]
    rewind = next((v for v in tv if v["op"] == "ref-moved"), None)
    judged = rewind or next((v for v in tv if v["snapshot_id"] == sid), None)
    prior = [v for v in tv if v is not judged and v["op"] != "ref-moved" and v["decision"] == "ADVANCE"
             and v["verdict_ms"] <= (judged or {}).get("verdict_ms", 1e18)]
    pinned = prior[-1]["snapshot_id"] if prior else None
    rows = {r[0]: json.loads(r[1]) for r in db.execute("SELECT snapshot_id, profile FROM profiles WHERE tbl=?", (case,))}
    base_files = [f for v in prior if v["op"] == "append" for f in rows.get(v["snapshot_id"], {}).get("added_files", [])]
    prof = rows.get(sid, {})
    snaps = [{"snapshot_id": s.snapshot_id, "parent": s.parent_snapshot_id, "timestamp_ms": s.timestamp_ms,
              "operation": s.summary.operation.value if s.summary else None, "schema_id": s.schema_id,
              "summary": {k: v for k, v in (s.summary.additional_properties if s.summary else {}).items()
                          if k in ("added-records", "deleted-records", "total-records", "added-data-files",
                                   "deleted-data-files", "total-data-files") or not k.startswith(("added-", "deleted-",
                                   "total-", "changed-", "removed-", "spark.", "engine-", "iceberg-", "app-id"))}}
             for s in sorted(md.snapshots, key=lambda s: s.sequence_number)][-14:]
    card = {
        "table": f"theirs.{case}", "format_version": md.format_version,
        "properties": dict(md.properties),
        "current_snapshot_id": md.current_snapshot_id,
        "consumer_pinned_snapshot_id": pinned,
        "snapshot_to_judge": judged["snapshot_id"] if judged else sid,
        "schemas": [{"schema_id": s.schema_id, "fields": [{"id": f.field_id, "name": f.name, "type": str(f.field_type),
                     "required": f.required} for f in s.fields]} for s in md.schemas],
        "current_schema_id": md.current_schema_id,
        "snapshots_oldest_first": snaps,
        "snapshots_retained_in_metadata": len(md.snapshots),
        "consumer_contract": CONTRACT,
        "profile": {
            "baseline": {"appends": len([v for v in prior if v["op"] == "append"]),
                         "median_added_records": statistics.median([sum(f["records"] for f in rows[v["snapshot_id"]]["added_files"])
                                                                    for v in prior if v["op"] == "append"]) if prior else None,
                         "columns": col_summary(base_files)},
            "snapshot_to_judge": {"operation": prof.get("op"), "added_files": len(prof.get("added_files", [])),
                                  "added_records": sum(f["records"] for f in prof.get("added_files", [])),
                                  "deleted_files": prof.get("deleted_files"), "deleted_rows": prof.get("deleted_rows"),
                                  "columns": col_summary(prof.get("added_files", [])),
                                  "per_file_key_check": [{"records": f["records"], "payment_id_lower": (f["cols"].get("payment_id") or {}).get("lower"),
                                                          "payment_id_upper": (f["cols"].get("payment_id") or {}).get("upper")}
                                                         for f in prof.get("added_files", [])]},
        },
    }
    json.dump(card, open(os.path.join(run, "cards", f"{case}.B.json"), "w"), indent=1, default=str)
    if judged:
        card["watcher_verdict"] = {k: judged[k] for k in ("decision", "facts", "signals", "blind", "info", "notes")}
    json.dump(card, open(os.path.join(run, "cards", f"{case}.A.json"), "w"), indent=1, default=str)
    print(case, sid, "judged" if judged else "NOT JUDGED", "pinned", pinned, os.path.getsize(os.path.join(run, "cards", f"{case}.A.json")))
