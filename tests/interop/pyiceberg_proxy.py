"""Live check: PyIceberg using IceAge's Iceberg REST proxy as its catalog.

Runs inside the exectable-demo image (PyIceberg 0.12) on the quickstart network. IceAge runs on
the host at :18100. Only the `interop` namespace is touched.
"""
import json
import sys
import time
import urllib.request

import pyarrow as pa
from pyiceberg.catalog import load_catalog
from pyiceberg.exceptions import ForbiddenError, NoSuchTableError

ICEAGE = "http://host.docker.internal:18100"
S3 = {
    "s3.endpoint": "http://minio:9000", "s3.access-key-id": "admin",
    "s3.secret-access-key": "password", "s3.region": "us-east-1", "s3.path-style-access": "true",
}


def api(method, path, body=None, actor="platform-admin"):
    req = urllib.request.Request(ICEAGE + path, method=method,
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json", "X-IceAge-Actor": actor})
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def policy(mode, **kw):
    body = {"mode": mode, "tables": ["interop.*"], **kw}
    code, out = api("PUT", "/api/iceberg-proxy/policies/site-a", body)
    print(f"  policy -> {out['mode']} tables={out['tables']} (HTTP {code})")


def catalog(actor, consumer=None):
    props = {"type": "rest", "uri": ICEAGE + "/iceberg", "warehouse": "site-a",
             "header.X-IceAge-Actor": actor, **S3}
    if consumer:
        props["header.X-IceAge-Consumer"] = consumer
    return load_catalog("iceage-proxy", **props)


def main_and_refs(tbl):
    tbl = tbl.refresh()
    return tbl.metadata.current_snapshot_id, {k: v.snapshot_id for k, v in tbl.metadata.refs.items()}


def step(n, title):
    print(f"\n[{n}] {title}")


schema = pa.schema([("order_id", pa.int64()), ("amount", pa.float64())])
rows = lambda ids: pa.table({"order_id": ids, "amount": [float(i) * 10 for i in ids]}, schema=schema)

step(1, "observe mode: PyIceberg creates interop.orders and appends through the proxy")
policy("observe")
etl = catalog("etl-bot")
print("  config prefix from proxy:", etl.properties.get("prefix"))
if ("interop",) not in etl.list_namespaces():
    etl.create_namespace("interop")
try:
    etl.drop_table("interop.orders")
except NoSuchTableError:
    pass
tbl = etl.create_table("interop.orders", schema=schema)
tbl.append(rows([1, 2, 3]))
main0, refs = main_and_refs(tbl)
print("  main:", main0, "refs:", refs)

step(2, "reads through the proxy register a consumer")
code, ch = api("POST", "/api/channels", {
    "catalog_id": "site-a", "logical_asset": "interop.orders", "channel_name": "interop-orders-current",
    "channel_tier": "CURRENT", "backing_mode": "iceberg_branch", "target_fqn": "interop.orders",
    "iceberg_ref": "main"})
print("  channel create HTTP", code, (ch or {}).get("channel_name") or ch)
reader = catalog("analyst", consumer="finance-dashboard")
t = reader.load_table("interop.orders")
print("  reader sees rows:", sorted(t.scan().to_arrow().column("order_id").to_pylist()))

step(3, "enforce mode: append to main is refused; branch write passes")
policy("enforce")
tbl = etl.load_table("interop.orders")
try:
    tbl.append(rows([4]))
    print("  UNEXPECTED: append to main succeeded")
except ForbiddenError as e:
    print("  ForbiddenError:", str(e)[:260])
print("  main unchanged:", main_and_refs(tbl)[0] == main0)
tbl = etl.load_table("interop.orders")
tbl.manage_snapshots().create_branch(snapshot_id=main0, branch_name="audit_py").commit()
tbl = etl.load_table("interop.orders")
tbl.append(rows([4]), branch="audit_py")
m, refs = main_and_refs(tbl)
print("  after branch append: main", m, "audit_py", refs.get("audit_py"))
code, pr = api("POST", "/api/prs/from-branch",
               {"catalog_id": "site-a", "target": "interop.orders", "branch": "audit_py",
                "engine": "PyIceberg 0.12"}, actor="etl-bot")
p = pr["pr"]
print(f"  from-branch PR #{p['number']} status={p['status']} author={p['author']} "
      f"rows base={pr['diff_summary']['base_rows']} head={pr['diff_summary']['head_rows']} "
      f"diff={pr['diff_summary']['row_diffs']['interop.orders']['symmetric_diff_count']}")
api("POST", f"/api/prs/{p['number']}/close", {})

step(4, "redirect mode: append to main lands on a new branch and opens a PR")
policy("redirect")
tbl = etl.load_table("interop.orders")
tbl.append(rows([5, 6]))
m, refs = main_and_refs(tbl)
ext = [k for k in refs if k.startswith("ext_")]
print("  client saw success; main unchanged:", m == main0, "new branch:", ext, "->", [refs[k] for k in ext])
print("  rows on main:", sorted(etl.load_table("interop.orders").scan().to_arrow().column("order_id").to_pylist()))
pr = None
for _ in range(30):
    code, prs = api("GET", "/api/prs")
    mine = [x for x in prs if x.get("branch_name") in ext]
    if mine:
        pr = mine[0]
        break
    time.sleep(1)
code, full = api("GET", f"/api/prs/{pr['number']}")
ds = full.get("diff_summary") or {}
print(f"  PR #{pr['number']} '{full['title']}' status={full['status']} author={full['author']}")
print("  external:", json.dumps(ds.get("external")))
print("  row diff:", json.dumps(ds.get("row_diff")))
print("  comparison:", (ds.get("comparison") or {}).get("note"))
print("  guardrails:", json.dumps(ds.get("guardrail_verdict")))

step(5, "the writer cannot approve its own write; another reviewer can; merge fast-forwards main")
code, out = api("POST", f"/api/prs/{pr['number']}/approve", {"approver": "etl-bot"}, actor="etl-bot")
print("  approve by etl-bot:", code, out.get("status") if isinstance(out, dict) else out)
code, out = api("POST", f"/api/prs/{pr['number']}/merge", {}, actor="etl-bot")
print("  merge before review:", code, (out or {}).get("error", out))
code, out = api("POST", f"/api/prs/{pr['number']}/approve", {"approver": "alice"}, actor="alice")
print("  approve by alice:", code, out.get("status"))
code, out = api("POST", f"/api/prs/{pr['number']}/merge", {}, actor="alice")
print("  merge:", code, out.get("status"))
m, refs = main_and_refs(etl.load_table("interop.orders"))
print("  main now:", m, "refs:", sorted(refs))
print("  rows on main:", sorted(etl.load_table("interop.orders").scan().to_arrow().column("order_id").to_pylist()))

step(6, "enforce mode refuses dropping the protected table")
policy("enforce")
try:
    etl.drop_table("interop.orders")
    print("  UNEXPECTED: drop succeeded")
except ForbiddenError as e:
    print("  ForbiddenError:", str(e)[:160])

step(7, "what IceAge recorded")
code, reads = api("GET", "/api/iceberg-proxy/reads?catalog_id=site-a&table=interop.orders")
print("  reads:", json.dumps(reads))
code, detail = api("GET", f"/api/channels/{ch.get('id', 'interop-orders-current')}")
print("  channel consumers:", [(c["consumer_name"], c.get("consumer_kind"), c.get("read_count_total")) for c in detail.get("consumers", [])])
code, ev = api("GET", "/api/audit-events?limit=40")
items = ev if isinstance(ev, list) else ev.get("events", ev.get("items", []))
for e in reversed(items):
    if e["action"].startswith("iceberg_proxy") or e["action"].startswith("pr."):
        d = e.get("details_json") or e.get("details") or {}
        print(f"  {e['action']:<28} {e['outcome']:<10} {e['actor']:<14} {e.get('resource_id') or ''} "
              f"{d.get('decision', '')} {d.get('enforce_would', '')} {d.get('branch', '')}")
policy("observe")
sys.exit(0)
