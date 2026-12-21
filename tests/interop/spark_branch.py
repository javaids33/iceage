import json, urllib.request
from pyspark.sql import SparkSession
ICEAGE = "http://host.docker.internal:18100"
def api(method, path, body=None, actor="platform-admin"):
    req = urllib.request.Request(ICEAGE + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json", "X-IceAge-Actor": actor})
    try:
        with urllib.request.urlopen(req) as r: return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e: return e.code, json.loads(e.read() or b"null")
spark = SparkSession.builder.remote("sc://localhost:50051").getOrCreate()
print("policy enforce:", api("PUT", "/api/iceberg-proxy/policies/site-a", {"mode": "enforce", "tables": ["interop.*"]})[0])
for sql in ["ALTER TABLE interop.orders CREATE BRANCH audit_sail",
            "INSERT INTO interop.orders.branch_audit_sail VALUES (9, 90.0)",
            "SELECT order_id FROM interop.orders.branch_audit_sail ORDER BY order_id"]:
    try:
        rows = spark.sql(sql).collect()
        print("ok:", sql, [r[0] for r in rows] if rows and sql.startswith("SELECT") else "")
    except Exception as e:
        print("fails:", sql, "->", str(e).splitlines()[0][:200])
code, pr = api("POST", "/api/prs/from-branch", {"catalog_id": "site-a", "target": "interop.orders", "branch": "audit_sail", "engine": "Sail 0.8.0"}, actor="spark-job")
if code == 200:
    print(f"from-branch PR #{pr['pr']['number']} status={pr['pr']['status']} base={pr['diff_summary']['base_rows']} head={pr['diff_summary']['head_rows']}")
    api("POST", f"/api/prs/{pr['pr']['number']}/close", {})
else:
    print("from-branch", code, pr)
print("policy observe:", api("PUT", "/api/iceberg-proxy/policies/site-a", {"mode": "observe", "tables": ["interop.*"]})[0])
