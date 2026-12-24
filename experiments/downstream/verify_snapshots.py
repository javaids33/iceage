"""Read every main snapshot of the S4 consumer tables and flag any with values in cents.

S4 multiplies `amount` by 100 upstream. A consumer snapshot whose largest money value is more than
10 times that of the table's first snapshot was built with the old code on the new input: wrong.

usage: python verify_snapshots.py <FDE_DIR> <cell prefix, e.g. s4dcr7>
"""
import datetime
import json
import sys

sys.path.insert(0, sys.argv[1])
import common  # noqa: E402
import pyarrow.compute as pc  # noqa: E402

PFX = sys.argv[2]
MONEY = {"app.refunds_daily": "refunded", "mart.customer_ltv": "lifetime_net",
         "mart.payments_mirror": "amount", "mart.segment_daily": "net_revenue",
         "mart.usd_daily": "net_usd"}
cat = common.catalog()
out, wrong = {}, 0
for table, col in MONEY.items():
    fqn = f"{PFX}_{table}"
    t = cat.load_table(fqn)
    main = t.metadata.refs.get("main")
    on_main, sid = set(), main.snapshot_id if main else None
    while sid:
        on_main.add(sid)
        s = t.metadata.snapshot_by_id(sid)
        sid = s.parent_snapshot_id if s else None
    rows, first = [], None
    for s in sorted(t.metadata.snapshots, key=lambda s: s.timestamp_ms):
        if s.snapshot_id not in on_main:
            continue
        a = t.scan(snapshot_id=s.snapshot_id).to_arrow()
        v = a[col] if col in a.column_names else None
        mx = pc.max(pc.abs(v)).as_py() if v is not None and len(a) else None
        first = first if first is not None else mx
        bad = bool(mx and first and mx > 10 * first)
        wrong += bad
        rows.append({"at": datetime.datetime.fromtimestamp(s.timestamp_ms / 1000).strftime("%H:%M:%S.%f")[:-3],
                     "op": s.summary.operation.value if s.summary else None, "rows": len(a),
                     "max_abs": round(mx, 2) if mx is not None else None, "wrong": bad})
    out[table] = rows
    print(table)
    for r in rows:
        print("   ", r["at"], r["op"], r["rows"], "max", r["max_abs"], "WRONG" if r["wrong"] else "")
print("snapshots with wrong values:", wrong)
json.dump({"tables": out, "wrong_snapshots": wrong}, open(f"out/{PFX}_snapshots.json", "w"), indent=2)
