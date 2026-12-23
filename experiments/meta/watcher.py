"""Consumer-side watcher: judges a foreign Iceberg table from its metadata alone.

It never reads a data file. Its storage credentials allow only `*/metadata/*`, and at the end it
proves this by trying one data-file read.

Usage:
  python watcher.py --catalog URI --s3 ENDPOINT --creds reader.json --namespace theirs \
                    --out DIR --stop STOPFILE [--timeout 3600]

Writes DIR/verdicts.jsonl (one line per judged snapshot), DIR/profiles.sqlite (the watcher's own
profile store), DIR/stateless.json and DIR/denial.json at the end.
"""
import argparse
import json
import os
import sqlite3
import statistics
import time

from pyiceberg.catalog import load_catalog
from pyiceberg.conversions import from_bytes
from pyiceberg.manifest import ManifestEntryStatus
from pyiceberg.types import (DateType, DecimalType, DoubleType, FloatType, IntegerType, LongType,
                             StringType, TimestampType, TimestamptzType, TimeType)

# The consumer's declared contract: what it reads from the producer's table.
USED = ["payment_id", "day", "amount", "fee", "currency", "status"]
KEY = "payment_id"
WARMUP = 3
NUMERIC = (IntegerType, LongType, FloatType, DoubleType, DecimalType)
TEMPORAL = (DateType, TimestampType, TimestamptzType, TimeType)
PROMOTIONS = {("int", "long"), ("float", "double")}


def tname(t):
    return str(t)


def is_promotion(old, new):
    if (tname(old), tname(new)) in PROMOTIONS:
        return True
    if isinstance(old, DecimalType) and isinstance(new, DecimalType):
        return new.scale == old.scale and new.precision >= old.precision
    return False


class TableState:
    def __init__(self, uuid, schema):
        self.uuid = uuid
        # Contract resolved to field ids once, at registration. Ids, not names, are tracked after.
        self.used = {f.field_id: f.name for f in schema.fields if f.name in USED}
        self.key_id = next((f.field_id for f in schema.fields if f.name == KEY), None)
        self.accepted = {f.field_id: (f.name, f.field_type) for f in schema.fields}
        self.seen_min, self.seen_max = {}, {}
        self.base_added_records = []
        self.base_upper = {}       # field id -> [per-file upper bounds] of accepted appends
        self.base_null_frac = {}   # field id -> [null fractions] of accepted appends
        self.judged = set()
        self.last_current = None
        self.held = False


def decode(ftype, raw):
    if raw is None:
        return None
    try:
        return from_bytes(ftype, raw)
    except Exception:
        return None


class Watcher:
    def __init__(self, args):
        creds = json.load(open(args.creds))
        self.cat = load_catalog("theirs", **{
            "type": "rest", "uri": args.catalog, "s3.endpoint": args.s3, "s3.region": "us-east-1",
            "s3.access-key-id": creds["access_key"], "s3.secret-access-key": creds["secret_key"]})
        self.ns = args.namespace
        self.out = args.out
        os.makedirs(self.out, exist_ok=True)
        self.vf = open(os.path.join(self.out, "verdicts.jsonl"), "a", buffering=1)
        self.db = sqlite3.connect(os.path.join(self.out, "profiles.sqlite"))
        self.db.execute("CREATE TABLE IF NOT EXISTS profiles (tbl TEXT, snapshot_id INTEGER, "
                        "profile TEXT, PRIMARY KEY (tbl, snapshot_id))")
        self.states = {}

    # ---- reading metadata -------------------------------------------------------------------
    def snapshot_entries(self, tbl, snap):
        """Entries written by this snapshot: ADDED and DELETED files. Counts manifest bytes read."""
        io = tbl.io
        added, deleted, nbytes = [], [], 0
        for m in snap.manifests(io):
            if m.added_snapshot_id != snap.snapshot_id:
                continue
            nbytes += m.manifest_length
            for e in m.fetch_manifest_entry(io, discard_deleted=False):
                if e.snapshot_id != snap.snapshot_id or e.data_file.content.value != 0:
                    continue
                if e.status == ManifestEntryStatus.ADDED:
                    added.append(e.data_file)
                elif e.status == ManifestEntryStatus.DELETED:
                    deleted.append(e.data_file)
        return added, deleted, nbytes

    def live_entries(self, tbl, snap):
        io = tbl.io
        out = []
        for m in snap.manifests(io):
            for e in m.fetch_manifest_entry(io, discard_deleted=True):
                if e.data_file.content.value == 0:
                    out.append((e.status, e.snapshot_id, e.data_file))
        return out

    @staticmethod
    def file_stats(df, schema):
        stats = {}
        for f in schema.fields:
            fid = f.field_id
            if not f.field_type.is_primitive:
                continue
            lo = decode(f.field_type, (df.lower_bounds or {}).get(fid))
            hi = decode(f.field_type, (df.upper_bounds or {}).get(fid))
            stats[fid] = {"lower": lo, "upper": hi,
                          "nulls": (df.null_value_counts or {}).get(fid),
                          "values": (df.value_counts or {}).get(fid)}
        return {"records": df.record_count, "cols": stats}

    # ---- judging ----------------------------------------------------------------------------
    def judge(self, name, tbl, st, snap, parent_total):
        t_start = time.time()
        md = tbl.metadata
        schema = md.schema_by_id(snap.schema_id) if snap.schema_id is not None else md.schema()
        op = snap.summary.operation.value if snap.summary else None
        summ = dict(snap.summary.additional_properties) if snap.summary else {}
        added, deleted, nbytes = self.snapshot_entries(tbl, snap)
        profiles = [self.file_stats(df, schema) for df in added]
        facts, signals, info, blind, notes = [], [], [], [], []
        cur = {f.field_id: (f.name, f.field_type) for f in schema.fields}

        # F1 schema, by field id against the last accepted schema
        for fid, (oname, otype) in st.accepted.items():
            used = fid in st.used
            if fid not in cur:
                (facts if used else info).append({"rule": "F1", "what": f"column {oname} dropped (id {fid})"})
            else:
                nname, ntype = cur[fid]
                if nname != oname:
                    (facts if used else info).append({"rule": "F1", "what": f"column id {fid} renamed {oname} -> {nname}"})
                if tname(ntype) != tname(otype):
                    item = {"rule": "F1", "what": f"column {nname} type {otype} -> {ntype}"}
                    (info if is_promotion(otype, ntype) or not used else facts).append(item)
        for fid, (nname, ntype) in cur.items():
            if fid not in st.accepted:
                info.append({"rule": "F1", "what": f"column {nname} ({ntype}) added, id {fid}"})

        total = int(summ.get("total-records", "0") or 0)
        del_rows = sum(df.record_count for df in deleted)
        if op == "replace":
            if parent_total is not None and total != parent_total:
                facts.append({"rule": "F6", "what": f"replace changed total records {parent_total} -> {total}"})
            else:
                notes.append(f"replace (compaction): total records unchanged at {total}")
        elif del_rows > 0 or op in ("overwrite", "delete"):
            facts.append({"rule": "F2", "what": f"{op}: {len(deleted)} files with {del_rows} live rows removed, "
                                                f"{sum(df.record_count for df in added)} rows added"})

        appended = op in ("append", "overwrite") and profiles
        if appended:
            # F4 duplicate key, by pigeonhole on a dense integer key
            if st.key_id in cur:
                for p in profiles:
                    c = p["cols"].get(st.key_id) or {}
                    lo, hi = c.get("lower"), c.get("upper")
                    if isinstance(lo, int) and isinstance(hi, int):
                        nonnull = p["records"] - (c.get("nulls") or 0)
                        if nonnull > hi - lo + 1:
                            facts.append({"rule": "F4", "what": f"file has {nonnull} key values in range "
                                          f"[{lo},{hi}] of width {hi - lo + 1}: duplicate {cur[st.key_id][0]} certain"})
            # F7 blind on used columns
            for fid in st.used:
                if fid not in cur:
                    continue
                for p in profiles:
                    c = p["cols"].get(fid) or {}
                    allnull = c.get("values") is not None and c.get("values") == c.get("nulls")
                    if (c.get("lower") is None or c.get("upper") is None) and not allnull:
                        blind.append({"rule": "F7", "what": f"no bounds for used column {cur[fid][0]}"})
                        break
            warm = len(st.base_added_records) >= WARMUP
            if warm:
                for fid in st.used:
                    if fid not in cur or fid == st.key_id:
                        continue
                    nname, ntype = cur[fid]
                    if isinstance(ntype, TEMPORAL):
                        continue
                    los = [p["cols"][fid]["lower"] for p in profiles if p["cols"].get(fid, {}).get("lower") is not None]
                    his = [p["cols"][fid]["upper"] for p in profiles if p["cols"].get(fid, {}).get("upper") is not None]
                    smin, smax = st.seen_min.get(fid), st.seen_max.get(fid)
                    if los and his and smin is not None:
                        nmin, nmax = min(los), max(his)
                        if isinstance(ntype, StringType):
                            if nmin < smin or nmax > smax:
                                facts.append({"rule": "F5", "what": f"{nname}: new value outside known domain "
                                              f"[{smin!r}, {smax!r}]: bounds now [{nmin!r}, {nmax!r}]"})
                        elif isinstance(ntype, NUMERIC):
                            if nmax > smax or nmin < smin:
                                f = {"rule": "F5", "what": f"{nname}: new extreme, bounds [{nmin}, {nmax}] vs seen [{smin}, {smax}]"}
                                hold = (smax > 0 and nmax > 2 * smax) or (smin > 0 and nmin < smin / 2)
                                (facts if hold else info).append(f)
                            base = st.base_upper.get(fid) or []
                            if base:
                                ratio = statistics.median(his) / statistics.median(base) if statistics.median(base) else None
                                if ratio and (ratio > 5 or ratio < 0.2):
                                    signals.append({"rule": "S2", "what": f"{nname}: median file upper bound x{ratio:.1f} of baseline"})
                    # S3 nulls
                    recs = sum(p["records"] for p in profiles)
                    nulls = sum((p["cols"].get(fid) or {}).get("nulls") or 0 for p in profiles)
                    base_nf = st.base_null_frac.get(fid) or []
                    if recs and base_nf and nulls / recs - statistics.median(base_nf) > 0.2:
                        signals.append({"rule": "S3", "what": f"{nname}: null fraction {nulls / recs:.2f}"})
                # S1 volume
                if op == "append":
                    n = sum(p["records"] for p in profiles)
                    med = statistics.median(st.base_added_records)
                    if not 0.5 * med <= n <= 1.5 * med:
                        signals.append({"rule": "S1", "what": f"added {n} records vs baseline median {med:.0f}"})

        decision = "HOLD" if (facts or signals or blind) else "ADVANCE"
        if decision == "ADVANCE":
            st.accepted = cur
            if appended:
                for p in profiles:
                    for fid, c in p["cols"].items():
                        if c.get("lower") is not None:
                            st.seen_min[fid] = c["lower"] if fid not in st.seen_min else min(st.seen_min[fid], c["lower"])
                        if c.get("upper") is not None:
                            st.seen_max[fid] = c["upper"] if fid not in st.seen_max else max(st.seen_max[fid], c["upper"])
                            st.base_upper.setdefault(fid, []).append(c["upper"])
                        if p["records"]:
                            st.base_null_frac.setdefault(fid, []).append((c.get("nulls") or 0) / p["records"])
                if op == "append":
                    st.base_added_records.append(sum(p["records"] for p in profiles))
        profile = {"snapshot_id": snap.snapshot_id, "parent": snap.parent_snapshot_id, "op": op,
                   "commit_ms": snap.timestamp_ms, "summary": summ, "schema_id": snap.schema_id,
                   "added_files": [{"records": p["records"], "cols": {cur.get(int(k), (str(k),))[0]: v for k, v in p["cols"].items()}}
                                   for p in profiles],
                   "deleted_files": len(deleted), "deleted_rows": del_rows}
        self.db.execute("INSERT OR REPLACE INTO profiles VALUES (?,?,?)",
                        (name, snap.snapshot_id, json.dumps(profile, default=str)))
        self.db.commit()
        return {"table": name, "snapshot_id": snap.snapshot_id, "parent": snap.parent_snapshot_id,
                "op": op, "commit_ms": snap.timestamp_ms, "verdict_ms": int(time.time() * 1000),
                "decision": decision, "facts": facts, "signals": signals, "blind": blind, "info": info,
                "notes": notes, "manifest_bytes": nbytes, "baseline_appends": len(st.base_added_records),
                "judge_ms": int((time.time() - t_start) * 1000)}

    def poll_table(self, name):
        tbl = self.cat.load_table(f"{self.ns}.{name}")
        md = tbl.metadata
        st = self.states.get(name)
        if st is None or st.uuid != str(md.table_uuid):
            st = TableState(str(md.table_uuid), md.schema())
            self.states[name] = st
        snap = tbl.current_snapshot()
        if snap is None or snap.snapshot_id == st.last_current:
            return
        by_id = {s.snapshot_id: s for s in md.snapshots}
        chain, s = [], snap
        while s is not None:
            chain.append(s)
            s = by_id.get(s.parent_snapshot_id) if s.parent_snapshot_id is not None else None
        chain.reverse()
        ids = [s.snapshot_id for s in chain]
        if st.last_current is not None and st.last_current not in ids:
            v = {"table": name, "snapshot_id": snap.snapshot_id, "parent": snap.parent_snapshot_id,
                 "op": "ref-moved", "commit_ms": snap.timestamp_ms, "verdict_ms": int(time.time() * 1000),
                 "decision": "HOLD", "facts": [{"rule": "F3", "what": f"current snapshot {snap.snapshot_id} is not a "
                                               f"descendant of the last current {st.last_current}: history rewound"}],
                 "signals": [], "blind": [], "info": [], "notes": [], "manifest_bytes": 0,
                 "baseline_appends": len(st.base_added_records)}
            self.vf.write(json.dumps(v, default=str) + "\n")
            st.held = True
        for s in chain:
            if s.snapshot_id in st.judged:
                continue
            parent = by_id.get(s.parent_snapshot_id)
            ptotal = int(parent.summary.additional_properties.get("total-records", "0")) if parent and parent.summary else None
            v = self.judge(name, tbl, st, s, ptotal)
            st.judged.add(s.snapshot_id)
            self.vf.write(json.dumps(v, default=str) + "\n")
        st.last_current = snap.snapshot_id

    # ---- end-of-run checks ------------------------------------------------------------------
    def stateless(self, name):
        """What a watcher with no store sees: current snapshot's added files vs the live EXISTING ones."""
        tbl = self.cat.load_table(f"{self.ns}.{name}")
        snap = tbl.current_snapshot()
        schema = tbl.metadata.schema()
        live = self.live_entries(tbl, snap)
        new = [self.file_stats(df, schema) for stt, sid, df in live if sid == snap.snapshot_id]
        old = [self.file_stats(df, schema) for stt, sid, df in live if sid != snap.snapshot_id]
        out = {"table": name, "snapshots_in_metadata": len(tbl.metadata.snapshots),
               "new_files": len(new), "existing_files": len(old), "range_changes": []}
        for f in schema.fields:
            if f.name not in USED or f.name == KEY or isinstance(f.field_type, TEMPORAL) or not old or not new:
                continue
            his = [p["cols"][f.field_id]["upper"] for p in new if p["cols"].get(f.field_id, {}).get("upper") is not None]
            ohis = [p["cols"][f.field_id]["upper"] for p in old if p["cols"].get(f.field_id, {}).get("upper") is not None]
            if his and ohis and isinstance(f.field_type, NUMERIC) and max(his) > 2 * max(ohis):
                out["range_changes"].append(f"{f.name}: new max {max(his)} vs existing max {max(ohis)}")
        return out

    def denial(self):
        """Try to read one data file. The policy must refuse it."""
        for name in self.states:
            tbl = self.cat.load_table(f"{self.ns}.{name}")
            snap = tbl.current_snapshot()
            for stt, sid, df in self.live_entries(tbl, snap):
                try:
                    with tbl.io.new_input(df.file_path).open() as fh:
                        fh.read(4)
                    return {"path_kind": "data", "denied": False}
                except Exception as exc:
                    return {"path_kind": "data", "denied": True, "error": type(exc).__name__ + ": " + str(exc)[:200]}
        return {"denied": None}

    def run(self, stop, timeout):
        t0 = time.time()
        while time.time() - t0 < timeout:
            try:
                names = [t[-1] for t in self.cat.list_tables(self.ns)]
            except Exception:
                names = []
            for n in names:
                try:
                    self.poll_table(n)
                except Exception as exc:
                    self.vf.write(json.dumps({"table": n, "error": type(exc).__name__ + ": " + str(exc)[:300],
                                              "at_ms": int(time.time() * 1000)}) + "\n")
            if os.path.exists(stop):
                break
            time.sleep(1.0)
        json.dump([self.stateless(n) for n in sorted(self.states)], open(os.path.join(self.out, "stateless.json"), "w"),
                  indent=1, default=str)
        json.dump(self.denial(), open(os.path.join(self.out, "denial.json"), "w"), indent=1)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    for a in ("--catalog", "--s3", "--creds", "--namespace", "--out", "--stop"):
        ap.add_argument(a, required=True)
    ap.add_argument("--timeout", type=float, default=3600)
    a = ap.parse_args()
    Watcher(a).run(a.stop, a.timeout)
