"""Live check: pyspark-client -> LakeSail 0.8.0 whose Iceberg REST catalog is IceAge's proxy."""
import json, time, urllib.request
from pyspark.sql import SparkSession

ICEAGE = "http://host.docker.internal:18100"

def api(method, path, body=None, actor="platform-admin"):
    req = urllib.request.Request(ICEAGE + path, method=method,
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json", "X-IceAge-Actor": actor})
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")

def policy(mode):
    code, out = api("PUT", "/api/iceberg-proxy/policies/site-a", {"mode": mode, "tables": ["interop.*"]})
    print(f"  policy -> {out['mode']} (HTTP {code})")

def refs():
    code, t = api("GET", "/api/catalogs/site-a/tables/interop.orders")
    return t

def main_snapshot():
    req = urllib.request.Request(ICEAGE + "/iceberg/v1/site-a/namespaces/interop/tables/orders")
    with urllib.request.urlopen(req) as r:
        m = json.loads(r.read())["metadata"]
    return m.get("current-snapshot-id"), {k: v["snapshot-id"] for k, v in m.get("refs", {}).items()}

spark = SparkSession.builder.remote("sc://localhost:50051").getOrCreate()

print("[1] read through the proxy")
spark.sql("SELECT order_id, amount FROM interop.orders ORDER BY order_id").show()

print("[2] enforce: INSERT INTO main")
policy("enforce")
before = main_snapshot()
try:
    spark.sql("INSERT INTO interop.orders VALUES (7, 70.0)").collect()
    print("  UNEXPECTED: insert succeeded")
except Exception as e:
    msg = str(e).splitlines()
    print("  error:", " | ".join(l.strip() for l in msg if l.strip())[:400])
print("  main unchanged:", main_snapshot()[0] == before[0])

print("[3] redirect: INSERT INTO main")
policy("redirect")
try:
    spark.sql("INSERT INTO interop.orders VALUES (8, 80.0)").collect()
    print("  insert returned without error")
except Exception as e:
    print("  error:", str(e)[:400])
after = main_snapshot()
print("  main unchanged:", after[0] == before[0], "refs:", after[1])
spark.sql("SELECT order_id FROM interop.orders ORDER BY order_id").show()
ext = [k for k in after[1] if k.startswith("ext_")]
for _ in range(30):
    code, prs = api("GET", "/api/prs")
    mine = [x for x in prs if x.get("branch_name") in ext]
    if mine:
        p = mine[0]
        print(f"  PR #{p['number']} '{p['title']}' status={p['status']} author={p['author']}")
        break
    time.sleep(1)

print("[4] branch write syntax")
for sql in ["INSERT INTO interop.orders.branch_audit_sail VALUES (9, 90.0)",
            "SELECT * FROM interop.orders VERSION AS OF 'main'"]:
    try:
        spark.sql(sql).collect()
        print("  ok:", sql)
    except Exception as e:
        print("  fails:", sql, "->", str(e).splitlines()[0][:200])
policy("observe")
