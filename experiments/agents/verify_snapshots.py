"""Read every snapshot of the S4 downstream tables and report the scale of their money column."""
import sys, json, datetime
sys.path.insert(0, sys.argv[1])
import common
import pyarrow.compute as pc
cat = common.catalog()
PFX = sys.argv[2] if len(sys.argv) > 2 else "s4agr7"
MONEY = {f"{PFX}_app.refunds_daily": "refunded", f"{PFX}_mart.customer_ltv": "lifetime_net",
         f"{PFX}_mart.payments_mirror": "amount", f"{PFX}_mart.segment_daily": "net_revenue",
         f"{PFX}_mart.usd_daily": "net_usd"}
out = {}
for fqn, col in MONEY.items():
    t = cat.load_table(fqn)
    main = t.metadata.refs.get("main")
    main_ids = set()
    sid = main.snapshot_id if main else None
    while sid:
        main_ids.add(sid); s = t.metadata.snapshot_by_id(sid); sid = s.parent_snapshot_id if s else None
    rows = []
    for s in sorted(t.metadata.snapshots, key=lambda s: s.timestamp_ms):
        if s.snapshot_id not in main_ids:
            continue
        a = t.scan(snapshot_id=s.snapshot_id).to_arrow()
        cols = a.column_names
        v = a[col] if col in cols else None
        mx = pc.max(pc.abs(v)).as_py() if v is not None and len(a) else None
        rows.append({"at": datetime.datetime.fromtimestamp(s.timestamp_ms / 1000).strftime("%H:%M:%S.%f")[:-3],
                     "op": s.summary.operation.value if s.summary else None, "rows": len(a),
                     "max_abs": round(mx, 2) if mx is not None else None, "columns": cols})
    out[fqn] = rows
    print(fqn)
    for r in rows:
        print("   ", r["at"], r["op"], r["rows"], "max", r["max_abs"], r["columns"])
json.dump(out, open(f"out/{PFX}_snapshots.json", "w"), indent=2)
