#!/usr/bin/env python3
"""Attach IceAge to Iceberg tables it did not create, and check that other readers still work.

What it does, against a running IceAge and its Iceberg REST catalog (for example the quickstart):

1. Creates a fresh namespace ``attach_<8 hex>`` with PyIceberg only (no IceAge): an unpartitioned
   ``orders`` table with appends, an overwrite, a delete, a tag and a branch; a partitioned
   ``events`` table; and ``daily``, a summary of ``orders`` written by hand.
2. Records each table's metadata location, then asks IceAge for the catalog tree, table detail and
   commit log, and checks that nothing was imported, copied or rewritten.
3. Runs the pull-request flow on ``daily``: open a PR from a git repository, check gates and row
   diff, let a PyIceberg writer commit to ``main`` while the PR is open, check that the merge is
   refused as out of date, update the branch, refuse self-approval, approve as a second user, merge,
   then revert.
4. Reads every table back with PyIceberg.
5. ``--probe-limits`` also runs the table-layout probes: native writes to a partitioned table
   (supported transform, then an unsupported one), and tables with position delete files (needs
   ``--spark-remote`` to create them; ``--sail-catalog`` adds the LakeSail-path probes). Each probe
   reports SUPPORTED (right rows), REFUSED (a clear error and nothing written) or UNSAFE.

Exit status is 0 when every core check passes and no probe is UNSAFE.

Requirements: Python 3.10+, ``pip install -r tests/attach_existing/requirements.txt``, ``git`` on
PATH, and an IceAge that can run Python ``exec`` bundles (the quickstart's ``dev_fallback`` mode, or
the container sandbox). S3 credentials are read from AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY.

IceAge must be able to read the temporary git repository this script creates on the local disk
(``source_type: local``), so run IceAge on the same host, not in a container without that mount.

The script changes IceAge settings: it adds a storage route, a catalog without Spark Connect and a
git repository named after the run's namespace (deleted at the end), generates a signing key if
there is none (kept), and sets the global guardrail to require one independent approval for the
duration of the run (the previous guardrail is restored at the end). Use a test instance.
"""
from __future__ import annotations

import argparse
from decimal import Decimal
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

import pyarrow as pa
import requests
import s3fs
from pyiceberg.catalog import load_catalog
from pyiceberg.expressions import EqualTo
from pyiceberg.partitioning import PartitionField, PartitionSpec
from pyiceberg.schema import Schema
from pyiceberg.transforms import IdentityTransform
from pyiceberg.types import DecimalType, DoubleType, LongType, NestedField, StringType

RESULTS: list[tuple[str, str, str]] = []


def record(check: str, ok: bool | None, evidence: str) -> None:
    status = "PASS" if ok else ("FAIL" if ok is False else "INFO")
    RESULTS.append((check, status, evidence))
    print(f"[{status}] {check}: {evidence}", flush=True)


def outcome(check: str, status: str, evidence: str) -> None:
    """Limit probes: SUPPORTED (right answer), REFUSED (clear error, nothing written), UNSAFE (wrong
    data or a leaked branch: fails the run), NOT TESTED."""
    RESULTS.append((check, status, evidence))
    print(f"[{status}] {check}: {evidence}", flush=True)


class Api:
    def __init__(self, base: str):
        self.base = base.rstrip("/")

    def call(self, method: str, path: str, actor: str = "alice", body=None, ok=(200,)):
        r = requests.request(method, self.base + path, json=body, timeout=600,
                             headers={"X-IceAge-Actor": actor})
        try:
            data = r.json()
        except ValueError:
            data = {"raw": r.text[:500]}
        if ok and r.status_code not in ok:
            raise RuntimeError(f"{method} {path} -> {r.status_code}: {json.dumps(data)[:500]}")
        return r.status_code, data


def table_state(rest_uri: str, ns: str, name: str) -> dict:
    r = requests.get(f"{rest_uri}/v1/namespaces/{ns}/tables/{name}", timeout=60)
    r.raise_for_status()
    d = r.json()
    m = d["metadata"]
    return {
        "metadata_location": d["metadata-location"],
        "refs": {k: v["snapshot-id"] for k, v in m.get("refs", {}).items()},
        "statistics": m.get("statistics", []),
        "properties": m.get("properties", {}),
    }


def ids(tbl, **scan_kw) -> list:
    return sorted(tbl.scan(**scan_kw).to_arrow().column("id").to_pylist())


def git(repo: str, *args: str) -> None:
    subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--api", default=os.environ.get("ICEAGE_API_URL", "http://127.0.0.1:18095"))
    ap.add_argument("--catalog-uri", default="http://127.0.0.1:18181",
                    help="Iceberg REST catalog, as reachable from this machine")
    ap.add_argument("--iceage-catalog-uri", default=None,
                    help="the same catalog as reachable from IceAge (default: --catalog-uri)")
    ap.add_argument("--s3-endpoint", default="http://127.0.0.1:19000")
    ap.add_argument("--iceage-s3-endpoint", default=None,
                    help="the same endpoint as reachable from IceAge (default: --s3-endpoint)")
    ap.add_argument("--bucket", default="attach-existing", help="bucket for the test tables; created if missing")
    ap.add_argument("--probe-limits", action="store_true", help="also reproduce the known native-path limits")
    ap.add_argument("--spark-remote", default=None,
                    help="Spark Connect URL (e.g. sc://127.0.0.1:15051) used by --probe-limits to write position deletes")
    ap.add_argument("--sail-catalog", default=None,
                    help="IceAge catalog id that runs SQL on LakeSail (e.g. site-a), for the LakeSail-path probes")
    ap.add_argument("--ns-prefix", default="attach_", help="prefix of the test namespace")
    ap.add_argument("--keep", action="store_true", help="keep the namespace and tables at the end")
    a = ap.parse_args()

    key, secret = os.environ.get("AWS_ACCESS_KEY_ID"), os.environ.get("AWS_SECRET_ACCESS_KEY")
    if not key or not secret:
        print("Set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY for the object store.", file=sys.stderr)
        return 2
    iceage_cat_uri = a.iceage_catalog_uri or a.catalog_uri
    iceage_s3 = a.iceage_s3_endpoint or a.s3_endpoint
    api = Api(a.api)
    ns = a.ns_prefix + uuid.uuid4().hex[:8]
    print(f"namespace {ns}, bucket {a.bucket}, IceAge {a.api}")

    cat = load_catalog("attach", **{
        "type": "rest", "uri": a.catalog_uri, "s3.endpoint": a.s3_endpoint,
        "s3.access-key-id": key, "s3.secret-access-key": secret,
        "s3.region": os.environ.get("AWS_REGION", "us-east-1"), "s3.path-style-access": "true",
    })
    fs = s3fs.S3FileSystem(key=key, secret=secret, client_kwargs={"endpoint_url": a.s3_endpoint})
    if not fs.exists(a.bucket):
        fs.mkdir(a.bucket)

    workdir = tempfile.mkdtemp(prefix="iceage-attach-")
    old_guardrail = None
    repo_id = None
    route_id = cat_id = None
    open_prs: set[int] = set()
    try:
        # ------------------------------------------------------------------ 1. tables, no IceAge
        cat.create_namespace(ns)
        schema = Schema(
            NestedField(1, "id", LongType(), required=False),
            NestedField(2, "day", StringType(), required=False),
            NestedField(3, "status", StringType(), required=False),
            NestedField(4, "amount", DoubleType(), required=False),
        )
        arrow_schema = schema.as_arrow()

        def rows(*rs):
            return pa.Table.from_pylist([dict(zip(["id", "day", "status", "amount"], r)) for r in rs],
                                        schema=arrow_schema)

        orders = cat.create_table(f"{ns}.orders", schema=schema, location=f"s3://{a.bucket}/{ns}/orders")
        orders.append(rows((1, "2026-12-01", "paid", 10.0), (2, "2026-12-01", "paid", 20.0),
                           (3, "2026-12-02", "cancelled", 30.0), (4, "2026-12-02", "paid", 40.0)))
        orders.append(rows((5, "2026-12-03", "paid", 50.0), (6, "2026-12-03", "cancelled", 60.0)))
        orders.overwrite(rows((101, "2026-12-01", "paid", 11.0)), overwrite_filter=EqualTo("day", "2026-12-01"))
        orders.delete(delete_filter=EqualTo("status", "cancelled"))
        orders = cat.load_table(f"{ns}.orders")
        hist = list(orders.snapshots())
        orders.manage_snapshots().create_tag(hist[0].snapshot_id, "first_load").commit()
        orders.manage_snapshots().create_branch(hist[1].snapshot_id, "audit").commit()
        orders = cat.load_table(f"{ns}.orders")
        print("orders snapshots:", [(s.snapshot_id, s.summary.operation.value) for s in orders.snapshots()])
        print("orders rows:", ids(orders))

        spec = PartitionSpec(PartitionField(source_id=2, field_id=1000, transform=IdentityTransform(), name="day"))
        events = cat.create_table(f"{ns}.events", schema=schema, partition_spec=spec,
                                  location=f"s3://{a.bucket}/{ns}/events")
        events.append(rows((1, "2026-12-01", "paid", 1.0), (2, "2026-12-02", "paid", 2.0),
                           (3, "2026-12-02", "cancelled", 3.0)))
        events.delete(delete_filter=EqualTo("status", "cancelled"))
        events = cat.load_table(f"{ns}.events")

        dschema = pa.schema([("day", pa.string()), ("orders", pa.int64()), ("revenue", pa.float64())])
        daily = cat.create_table(f"{ns}.daily", schema=dschema, location=f"s3://{a.bucket}/{ns}/daily")
        # Hand-maintained summary with one stale row (2026-12-09 has no orders any more).
        daily.append(pa.Table.from_pylist([
            {"day": "2026-12-01", "orders": 1, "revenue": 11.0}, {"day": "2026-12-02", "orders": 1, "revenue": 40.0},
            {"day": "2026-12-03", "orders": 1, "revenue": 50.0}, {"day": "2026-12-09", "orders": 3, "revenue": 99.0},
        ], schema=dschema))
        daily = cat.load_table(f"{ns}.daily")
        expected_refs = {t: table_state(a.catalog_uri, ns, t)["refs"] for t in ("orders", "events", "daily")}
        before = {t: table_state(a.catalog_uri, ns, t)["metadata_location"] for t in ("orders", "events", "daily")}

        # ------------------------------------------------------------------ IceAge configuration
        route_id = "route-" + ns.replace("_", "-")
        api.call("POST", "/api/storage-routes", body={
            "id": route_id, "name": route_id, "scheme": "s3", "prefix": f"s3://{a.bucket}/", "provider": "minio",
            "config": {"endpoint": iceage_s3, "region": os.environ.get("AWS_REGION", "us-east-1"),
                       "bucket_name": a.bucket, "allow_http": iceage_s3.startswith("http:"), "path_style": True},
            "credentials": {"access_key_id": key, "secret_access_key": secret},
        })
        cat_id = ns.replace("_", "-")
        api.call("POST", "/api/catalogs", body={
            "id": cat_id, "name": cat_id + " (attach test, no Spark Connect)", "uri": iceage_cat_uri,
            "warehouse": f"s3://{a.bucket}/", "storage_route_id": route_id, "auth_type": "none",
        })
        _, keys = api.call("GET", "/api/keys")
        if not any(k.get("status") == "ACTIVE" for k in (keys if isinstance(keys, list) else [])):
            api.call("POST", "/api/keys", body={"action": "generate", "label": "attach-test"})
        _, grs = api.call("GET", "/api/guardrails")
        old_guardrail = next((g for g in grs if g["scope"] == "global"), None)
        if old_guardrail is None:
            raise RuntimeError("IceAge has no global guardrail to adjust")
        api.call("PUT", "/api/guardrails", body={**old_guardrail, "require_approvals": 1,
                                                  "require_independent_approver": True})

        # ------------------------------------------------------------------ 2. attach
        _, tree = api.call("GET", f"/api/catalogs/{cat_id}/tree")
        assets = {x["fqn"]: x for n in tree.get("namespaces", []) if n["namespace"] == ns for x in n["assets"]}
        record("A2 discovers existing tables without import",
               set(assets) == {f"{ns}.orders", f"{ns}.events", f"{ns}.daily"},
               f"tree lists {sorted(assets)}")
        _, det = api.call("GET", f"/api/catalogs/{cat_id}/tables/{ns}.orders")
        refs = {r["name"]: (r["type"], int(r["snapshot_id"])) for r in det["refs"]}
        want = {k: ("tag" if k == "first_load" else "branch", v) for k, v in expected_refs["orders"].items()}
        record("A2 shows history, branches and tags",
               len(det["snapshots"]) == len(list(orders.snapshots())) and refs == want,
               f"{len(det['snapshots'])} snapshots, refs {refs}")
        prev = det.get("preview") or {}
        record("A2 row preview matches PyIceberg (unpartitioned, copy-on-write deletes)",
               sorted(r["id"] for r in prev.get("rows", [])) == ids(orders), f"preview ids {sorted(r['id'] for r in prev.get('rows', []))}")
        for t in ("events", "daily"):
            api.call("GET", f"/api/catalogs/{cat_id}/tables/{ns}.{t}")
        time.sleep(3)
        after = {t: table_state(a.catalog_uri, ns, t)["metadata_location"] for t in before}
        record("A2 attaching rewrites no metadata", after == before,
               "metadata locations unchanged" if after == before else f"changed: {after}")

        # ------------------------------------------------------------------ 3. PR flow on `daily`
        repo = os.path.join(workdir, "transforms")
        os.makedirs(os.path.join(repo, "daily"))
        with open(os.path.join(repo, "daily", "manifest.json"), "w") as f:
            json.dump({"name": "daily", "version": "1.0.0", "kind": "exec", "runtime": "python", "protocol": "jsonl",
                       "entrypoint": "run.py", "target": f"{ns}.daily", "inputs": {"orders": f"{ns}.orders"},
                       "output_schema": {"day": "string", "orders": "int64", "revenue": "float64"},
                       "gates": [{"check": "min_rows", "value": 1}, {"check": "not_null", "column": "day"},
                                 {"check": "unique", "column": "day"}]}, f, indent=1)
        with open(os.path.join(repo, "daily", "run.py"), "w") as f:
            f.write(
                "import json, os\n"
                "agg = {}\n"
                "with open(os.path.join(os.environ['IN_DIR'], 'orders.jsonl')) as fh:\n"
                "    for line in fh:\n"
                "        r = json.loads(line)\n"
                "        n, s = agg.get(r['day'], (0, 0.0))\n"
                "        agg[r['day']] = (n + 1, s + r['amount'])\n"
                "for day in sorted(agg):\n"
                "    print(json.dumps({'day': day, 'orders': agg[day][0], 'revenue': round(agg[day][1], 2)}))\n")
        subprocess.run(["git", "init", "-q", "-b", "main", repo], check=True)
        git(repo, "config", "user.name", "attach-test")
        git(repo, "config", "user.email", "attach-test")
        git(repo, "add", ".")
        git(repo, "commit", "-qm", "daily summary from orders")
        repo_name = "attach-" + ns
        _, created = api.call("POST", "/api/git-repos", body={"name": repo_name, "source_type": "local",
                                                              "location": repo.replace("\\", "/"),
                                                              "default_branch": "main"})
        repo_id = created.get("id")

        base_snap = daily.current_snapshot().snapshot_id
        _, pr = api.call("POST", f"/api/git-repos/{repo_name}/open-pr", body={
            "git_ref": "main", "subpath": "daily", "catalog_id": cat_id, "title": "Attach code to daily",
            "author": "alice"})
        num = pr["number"]
        open_prs.add(num)
        ds = pr.get("diff_summary") or {}
        rd = ds.get("row_diff") or {}
        record("A3 PR opens and builds on a branch", pr["status"] == "AWAITING_REVIEW" and pr["branch_name"] in
               table_state(a.catalog_uri, ns, "daily")["refs"], f"PR #{num} {pr['status']} branch {pr['branch_name']}")
        gate_warnings = (ds.get("guardrail_verdict") or {}).get("warnings", [])
        record("A3 quality gates pass on the PR", pr["status"] != "CHECKS_FAILING" and gate_warnings == [],
               f"status {pr['status']}, gate failures {gate_warnings}")
        # Control: the same transform with a gate that must fail, so a pass above means the gates ran.
        with open(os.path.join(repo, "daily", "manifest.json")) as f:
            failing = json.load(f)
        failing["gates"] = [{"check": "min_rows", "value": 100}]
        os.makedirs(os.path.join(repo, "daily_gatecheck"))
        with open(os.path.join(repo, "daily_gatecheck", "manifest.json"), "w") as f:
            json.dump(failing, f)
        shutil.copy(os.path.join(repo, "daily", "run.py"), os.path.join(repo, "daily_gatecheck", "run.py"))
        git(repo, "add", ".")
        git(repo, "commit", "-qm", "gate control")
        _, ctrl = api.call("POST", f"/api/git-repos/{repo_name}/open-pr", body={
            "git_ref": "main", "subpath": "daily_gatecheck", "catalog_id": cat_id,
            "title": "gate control", "author": "alice", "branch_name": "gatecheck"})
        open_prs.add(ctrl["number"])
        cw = ((ctrl.get("diff_summary") or {}).get("guardrail_verdict") or {}).get("warnings", [])
        record("A3 a failing gate is reported (control PR)",
               ctrl["status"] == "CHECKS_FAILING" and any("min_rows" in w for w in cw),
               f"status {ctrl['status']}, gate failures {cw}")
        api.call("POST", f"/api/prs/{ctrl['number']}/close", body={})
        open_prs.discard(ctrl["number"])
        record("A3 row diff is right (stale 2026-12-09 row removed, nothing else)",
               rd.get("base_rows") == 4 and rd.get("head_rows") == 3 and rd.get("except_all_count") == 1
               and [r["day"] for r in rd.get("sample_removed", [])] == ["2026-12-09"],
               f"base {rd.get('base_rows')} head {rd.get('head_rows')} EXCEPT ALL {rd.get('except_all_count')} "
               f"removed {rd.get('sample_removed')}")
        st = table_state(a.catalog_uri, ns, "daily")
        head_id = int(pr["head_snapshots"][f"{ns}.daily"])
        record("A4 code file is registered but its blob is not listed in metadata.json (PyIceberg 0.12 rule)",
               any(s["snapshot-id"] == head_id for s in st["statistics"])
               and all(s.get("blob-metadata") == [] for s in st["statistics"]),
               f"statistics entries {[(s['snapshot-id'], s.get('blob-metadata')) for s in st['statistics']]}")

        # 5. foreign write while the PR is open
        daily = cat.load_table(f"{ns}.daily")
        daily.append(pa.Table.from_pylist([{"day": "2026-12-10", "orders": 0, "revenue": 0.0}], schema=dschema))
        daily = cat.load_table(f"{ns}.daily")
        foreign_snap = daily.current_snapshot().snapshot_id
        record("A5 PyIceberg write to main is not blocked while a PR is open", foreign_snap != base_snap,
               f"main {base_snap} -> {foreign_snap}")
        code, body = api.call("POST", f"/api/prs/{num}/merge", actor="bob", ok=None)
        record("A5 merge of the stale PR is refused", code == 409 and "moved" in json.dumps(body),
               f"HTTP {code} {body.get('error', '')[:160]}")
        conflict = requests.post(f"{a.catalog_uri}/v1/namespaces/{ns}/tables/daily", timeout=60, json={
            "requirements": [{"type": "assert-ref-snapshot-id", "ref": "main", "snapshot-id": base_snap}],
            "updates": [{"action": "set-snapshot-ref", "ref-name": "main", "type": "branch",
                         "snapshot-id": int(pr["head_snapshots"][f"{ns}.daily"])}]})
        record("A5 catalog rejects the same fast-forward with assert-ref-snapshot-id", conflict.status_code == 409,
               f"HTTP {conflict.status_code}")
        _, pr = api.call("POST", f"/api/prs/{num}/update-branch", actor="alice")
        rd = (pr.get("diff_summary") or {}).get("row_diff") or {}
        record("A5 update-branch rebuilds on the new main", int(pr["base_snapshots"][f"{ns}.daily"]) == foreign_snap,
               f"base now {pr['base_snapshots']}, diff base {rd.get('base_rows')} head {rd.get('head_rows')} "
               f"EXCEPT ALL {rd.get('except_all_count')}")

        code, body = api.call("POST", f"/api/prs/{num}/approve", actor="alice", body={}, ok=None)
        record("A3 author cannot approve own PR", code == 403, f"HTTP {code} {body.get('error', '')[:120]}")
        _, pr = api.call("POST", f"/api/prs/{num}/approve", actor="bob", body={})
        record("A3 second user approves", pr["status"] == "READY", f"status {pr['status']} approvals {pr['approvals']}")
        _, pr = api.call("POST", f"/api/prs/{num}/merge", actor="bob")
        open_prs.discard(num)
        daily = cat.load_table(f"{ns}.daily")
        merged_snap = daily.current_snapshot().snapshot_id
        got = sorted((r["day"], r["orders"], r["revenue"]) for r in daily.scan().to_arrow().to_pylist())
        record("A3 merge fast-forwards main; PyIceberg reads the result",
               pr["status"] == "MERGED" and got == [("2026-12-01", 1, 11.0), ("2026-12-02", 1, 40.0), ("2026-12-03", 1, 50.0)],
               f"main {merged_snap} rows {got}")
        _, log = api.call("GET", f"/api/catalogs/{cat_id}/tables/{ns}.daily")
        record("A3 merged snapshot carries signed code", log.get("active_code_status") == "SIGNED_VERIFIED",
               f"active_code_status {log.get('active_code_status')}")
        _, rev = api.call("POST", f"/api/catalogs/{cat_id}/tables/{ns}.daily/revert", actor="bob", body={})
        daily = cat.load_table(f"{ns}.daily")
        record("A3 revert restores the pre-merge snapshot",
               daily.current_snapshot().snapshot_id == foreign_snap and daily.properties.get("table-code.hold") == "true",
               f"reverted to {rev.get('reverted_to_snapshot_id')}, main {daily.current_snapshot().snapshot_id}, "
               f"hold={daily.properties.get('table-code.hold')}")

        # ------------------------------------------------------------------ 4. readers afterwards
        for t, want_ids in (("orders", ids(orders)), ("events", [1, 2])):
            tbl = cat.load_table(f"{ns}.{t}")
            record(f"A4 PyIceberg still reads {t}", ids(tbl) == want_ids and tbl.metadata.refs.keys() >= expected_refs[t].keys(),
                   f"current {tbl.current_snapshot().snapshot_id} ids {ids(tbl)} refs {sorted(tbl.metadata.refs)}")
        daily = cat.load_table(f"{ns}.daily")
        record("A4 PyIceberg reads daily after revert", daily.scan().to_arrow().num_rows == 5,
               f"{daily.scan().to_arrow().num_rows} rows (4 original + 1 foreign)")

        # ------------------------------------------------------------------ 6. limit probes
        if a.probe_limits:
            spark = None
            if a.spark_remote:
                from pyspark.sql import SparkSession
                spark = SparkSession.builder.remote(a.spark_remote).getOrCreate()
            probes = (
                ("L1 partitioned table", probe_partitioned, None),
                ("L1b unsupported partition transform", probe_partition_refused, None),
                ("L2 delete files (native)", probe_delete_files, "needs --spark-remote"),
                ("L2s delete files (LakeSail path)", probe_delete_files_sail,
                 "needs --spark-remote and --sail-catalog"),
                ("L3 LakeSail build failure cleanup", probe_sail_failure_cleanup, "needs --sail-catalog"),
            )
            try:
                for label, probe, needs in probes:
                    if (needs and "spark" in needs and spark is None) or (needs and "sail-catalog" in needs
                                                                         and not a.sail_catalog):
                        outcome(label, "NOT TESTED", needs)
                        continue
                    try:
                        probe(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark)
                    except Exception as e:  # noqa: BLE001
                        outcome(label, "UNSAFE", f"probe did not complete, check by hand: {type(e).__name__}: {str(e)[:300]}")
                outcome("L4 equality delete files", "NOT TESTED",
                        "no writer here produces them; the native reader refuses them (unit test scan_refuses_equality_deletes)")
            finally:
                if spark is not None:
                    spark.stop()
    except Exception as e:  # noqa: BLE001
        record("run completed", False, f"{type(e).__name__}: {str(e)[:400]}")
    finally:
        for n in sorted(open_prs):
            api.call("POST", f"/api/prs/{n}/close", body={}, ok=None)
        if old_guardrail is not None:
            code, _ = api.call("PUT", "/api/guardrails", body=old_guardrail, ok=None)
            if code != 200:
                print(f"WARNING: could not restore the global guardrail (HTTP {code})")
        if repo_id is not None:
            api.call("DELETE", f"/api/git-repos/{repo_id}", ok=None)
        if cat_id is not None:
            api.call("DELETE", f"/api/catalogs/{cat_id}", ok=None)
        if route_id is not None:
            api.call("DELETE", f"/api/storage-routes/{route_id}", ok=None)
        if not a.keep:
            for t in ("orders", "events", "daily", "events_mor", "events_mor_src", "events_dec"):
                try:
                    cat.purge_table(f"{ns}.{t}")
                except Exception:
                    pass
            try:
                cat.drop_namespace(ns)
            except Exception as e:
                print("namespace not dropped:", e)
        shutil.rmtree(workdir, ignore_errors=True)

    print("\n| Check | Result | Evidence |\n|---|---|---|")
    for c, s, e in RESULTS:
        print(f"| {c} | {s} | {e.replace('|', '/')} |")
    return 1 if any(s in ("FAIL", "UNSAFE") for _, s, _ in RESULTS) else 0


def open_probe_pr(api, repo, repo_name, sub, manifest, script, cat_id, open_prs, ok=(200,)):
    os.makedirs(os.path.join(repo, sub), exist_ok=True)
    with open(os.path.join(repo, sub, "manifest.json"), "w") as f:
        json.dump(manifest, f)
    with open(os.path.join(repo, sub, "run.py"), "w") as f:
        f.write(script)
    git(repo, "add", ".")
    git(repo, "commit", "-qm", f"probe {sub}")
    code, pr = api.call("POST", f"/api/git-repos/{repo_name}/open-pr", ok=ok, body={
        "git_ref": "main", "subpath": sub, "catalog_id": cat_id, "title": f"probe {sub}", "author": "alice"})
    if code == 200:
        open_prs.add(pr["number"])
    return code, pr


PASSTHROUGH = ("import os, sys\n"
               "sys.stdout.write(open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')).read())\n")


def attempt(fn):
    """Run fn; return (value, None) or (None, short error)."""
    try:
        return fn(), None
    except Exception as e:  # noqa: BLE001
        return None, f"{type(e).__name__}: {str(e)[:200]}"


def sail_ids(spark, sql):
    return sorted(r[0] for r in spark.sql(sql).collect())


def pr_refs(rest_uri, ns, table):
    return {k for k in table_state(rest_uri, ns, table)["refs"] if k.startswith("pr_")}


def merge_check_revert(api, cat, cat_id, fqn, pr, open_prs, check):
    """Approve as bob, merge, run check() against main, then revert to the pre-merge snapshot."""
    pre = cat.load_table(fqn).current_snapshot().snapshot_id
    api.call("POST", f"/api/prs/{pr['number']}/approve", actor="bob", body={})
    _, merged = api.call("POST", f"/api/prs/{pr['number']}/merge", actor="bob")
    open_prs.discard(pr["number"])
    try:
        return merged.get("status"), check()
    finally:
        api.call("POST", f"/api/catalogs/{cat_id}/tables/{fqn}/revert", actor="bob",
                 body={"snapshot_id": str(pre)}, ok=None)


def probe_partitioned(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark):
    """L1 (A6.1): native PR build and merge on an identity(day)-partitioned table. The input is
    `orders` (same columns), not the target itself, so the merged bundle does not feed itself."""
    fqn = f"{ns}.events"
    flt = EqualTo("day", "2026-12-01")
    truth = ids(cat.load_table(f"{ns}.orders"), row_filter=flt)
    _, pr = open_probe_pr(api, repo, repo_name, "events_copy", {
        "name": "events_copy", "version": "1.0.0", "kind": "exec", "runtime": "python", "protocol": "jsonl",
        "entrypoint": "run.py", "target": fqn, "inputs": {"src": f"{ns}.orders"},
        "output_schema": {"id": "int64", "day": "string", "status": "string", "amount": "float64"}},
        PASSTHROUGH, cat_id, open_prs)
    tbl = cat.load_table(fqn)
    sid = tbl.metadata.refs[pr["branch_name"]].snapshot_id
    files = [(t.file.spec_id, str(t.file.partition)) for t in tbl.scan(snapshot_id=sid).plan_files()]
    py_branch, py_err = attempt(lambda: ids(tbl, snapshot_id=sid, row_filter=flt))
    sail_sql = f"SELECT id FROM {fqn} VERSION AS OF {sid} WHERE day = '2026-12-01'"
    sail_branch, sail_err = attempt(lambda: sail_ids(spark, sail_sql)) if spark else (None, "no --spark-remote")

    def on_main():
        t = cat.load_table(fqn)
        py, pe = attempt(lambda: ids(t, row_filter=flt))
        sl, se = (attempt(lambda: sail_ids(spark, f"SELECT id FROM {fqn} WHERE day = '2026-12-01'"))
                  if spark else (None, "no --spark-remote"))
        return py, pe, sl, se

    status, (py_main, py_main_err, sail_main, sail_main_err) = merge_check_revert(
        api, cat, cat_id, fqn, pr, open_prs, on_main)
    spec_id = tbl.metadata.default_spec_id
    ok = (files and all(s == spec_id and p != "Record[]" for s, p in files)
          and py_branch == truth and py_main == truth
          and (spark is None or (sail_branch == truth and sail_main == truth)))
    outcome("L1 native write to a partitioned table (identity(day)): branch and merged main",
            "SUPPORTED" if ok else "UNSAFE",
            f"files {files} (default spec {spec_id}); filter day='2026-12-01' expected {truth}: "
            f"PyIceberg branch {py_branch or py_err}, LakeSail branch {sail_branch or sail_err}; "
            f"merge {status}: PyIceberg main {py_main or py_main_err}, LakeSail main {sail_main or sail_main_err}; reverted")


def probe_partition_refused(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark):
    """L1b: a partition transform the native writer does not implement is refused before writing."""
    fqn = f"{ns}.events_dec"
    schema = Schema(NestedField(1, "id", LongType(), required=False),
                    NestedField(2, "amt", DecimalType(10, 2), required=False))
    spec = PartitionSpec(PartitionField(source_id=2, field_id=1000, transform=IdentityTransform(), name="amt"))
    t = cat.create_table(fqn, schema=schema, partition_spec=spec, location=f"s3://{a.bucket}/{ns}/events_dec")
    t.append(pa.Table.from_pylist([{"id": 1, "amt": Decimal("1.00")}], schema=schema.as_arrow()))
    before = table_state(a.catalog_uri, ns, "events_dec")
    code, body = open_probe_pr(api, repo, repo_name, "events_dec", {
        "name": "events_dec", "version": "1.0.0", "kind": "exec", "runtime": "python", "protocol": "jsonl",
        "entrypoint": "run.py", "target": fqn, "inputs": {"src": f"{ns}.orders"},
        "output_schema": {"id": "int64", "amt": "float64"}},
        "import json, os\n"
        "for line in open(os.path.join(os.environ['IN_DIR'], 'src.jsonl')):\n"
        "    r = json.loads(line)\n"
        "    print(json.dumps({'id': r['id'], 'amt': r['amount']}))\n",
        cat_id, open_prs, ok=None)
    after = table_state(a.catalog_uri, ns, "events_dec")
    refused = (code != 200 and "UNSUPPORTED_TABLE" in json.dumps(body)
               and after["metadata_location"] == before["metadata_location"])
    outcome("L1b native write with an unsupported partition source (identity on decimal)",
            "REFUSED" if refused else "UNSAFE",
            f"HTTP {code} {json.dumps(body)[:260]}; table metadata "
            f"{'unchanged' if after['metadata_location'] == before['metadata_location'] else 'CHANGED'}, "
            f"refs {sorted(after['refs'])}")


def probe_delete_files(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark):
    """L2 (A6.4, A6.5): preview, row count, diff, PR build and merge on a table with position deletes.
    The input is `events_mor_src`, a second table with the same rows and the same position delete:
    IceAge refuses a bundle that reads its own target."""
    _write_mor(spark, ns, "events_mor")
    _write_mor(spark, ns, "events_mor_src")
    fqn = f"{ns}.events_mor"
    tbl = cat.load_table(fqn)
    n_del = int(tbl.current_snapshot().summary.additional_properties.get("total-position-deletes", "0"))
    truth = ids(tbl)
    _, det = api.call("GET", f"/api/catalogs/{cat_id}/tables/{fqn}")
    preview = sorted(r["id"] for r in (det.get("preview") or {}).get("rows", []))
    main_rows = next((b.get("row_count") for b in det.get("branch_summaries", []) if b["name"] == "main"), None)
    _, pr = open_probe_pr(api, repo, repo_name, "mor_copy", {
        "name": "mor_copy", "version": "1.0.0", "kind": "exec", "runtime": "python", "protocol": "jsonl",
        "entrypoint": "run.py", "target": fqn, "inputs": {"src": f"{ns}.events_mor_src"},
        "output_schema": {"id": "int64", "status": "string"},
        "gates": [{"check": "unique", "column": "id"}]}, PASSTHROUGH, cat_id, open_prs)
    rd = (pr.get("diff_summary") or {}).get("row_diff") or {}
    tbl = cat.load_table(fqn)
    branch_ids = ids(tbl, snapshot_id=tbl.metadata.refs[pr["branch_name"]].snapshot_id)

    def on_main():
        main_py = ids(cat.load_table(fqn))
        main_sail = sail_ids(spark, f"SELECT id FROM {fqn}")
        return main_py, main_sail

    status, (main_py, main_sail) = merge_check_revert(api, cat, cat_id, fqn, pr, open_prs, on_main)
    # A summary row count with delete files present is unknown (None), never total minus deletes;
    # the PR's base_rows is counted exactly.
    ok = (preview == truth and main_rows in (None, len(truth)) and rd.get("base_rows") == len(truth)
          and rd.get("head_rows") == len(truth) and branch_ids == truth and main_py == truth and main_sail == truth)
    outcome("L2 native path on a table with position deletes: preview, row count, diff, PR, merge",
            "SUPPORTED" if ok else "UNSAFE",
            f"{n_del} position delete(s); PyIceberg ids {truth}; IceAge preview {preview}, main row_count {main_rows}; "
            f"diff base_rows {rd.get('base_rows')} head_rows {rd.get('head_rows')} EXCEPT ALL {rd.get('except_all_count')}; "
            f"PR branch ids {branch_ids}; merge {status}: main PyIceberg {main_py}, LakeSail {main_sail}; reverted")


def probe_delete_files_sail(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark):
    """L2s (A6.6): the same PR on a catalog that runs SQL on LakeSail."""
    fqn = f"{ns}.events_mor"
    truth = ids(cat.load_table(fqn))
    code, pr = open_probe_pr(api, repo, repo_name, "mor_copy_sail", {
        "name": "mor_copy_sail", "version": "1.0.0", "kind": "sql", "entrypoint": "run.py", "target": fqn,
        "inputs": {"src": f"{ns}.events_mor_src"}}, f"SELECT id, status FROM {{{{src}}}}", a.sail_catalog, open_prs, ok=None)
    leaked = pr_refs(a.catalog_uri, ns, "events_mor")
    if code == 200:
        tbl = cat.load_table(fqn)
        branch_ids = ids(tbl, snapshot_id=tbl.metadata.refs[pr["branch_name"]].snapshot_id)
        rd = (pr.get("diff_summary") or {}).get("row_diff") or {}
        ok = branch_ids == truth and rd.get("base_rows") == len(truth)
        outcome("L2s LakeSail-path PR on a table with position deletes", "SUPPORTED" if ok else "UNSAFE",
                f"PR #{pr['number']} {pr['status']}; branch ids {branch_ids} (PyIceberg main {truth}); "
                f"diff base_rows {rd.get('base_rows')} head_rows {rd.get('head_rows')} EXCEPT ALL {rd.get('except_all_count')}")
        api.call("POST", f"/api/prs/{pr['number']}/close", body={}, ok=None)
        open_prs.discard(pr["number"])
    else:
        outcome("L2s LakeSail-path PR on a table with position deletes", "REFUSED" if not leaked else "UNSAFE",
                f"HTTP {code} {json.dumps(pr)[:200]}; pr_* branches left: {sorted(leaked)}")


def probe_sail_failure_cleanup(api, cat, a, ns, cat_id, repo, repo_name, open_prs, spark):
    """L3: a LakeSail-path build that fails after writing its branch leaves no pr_* branch.
    The input is `events` (same columns as `orders`), not the target itself."""
    fqn = f"{ns}.orders"
    before = pr_refs(a.catalog_uri, ns, "orders")
    code, body = open_probe_pr(api, repo, repo_name, "orders_badgate", {
        "name": "orders_badgate", "version": "1.0.0", "kind": "sql", "entrypoint": "run.py", "target": fqn,
        "inputs": {"src": f"{ns}.events"}, "gates": [{"check": "unique", "column": "no_such_column"}]},
        "SELECT * FROM {{src}}", a.sail_catalog, open_prs, ok=None)
    leaked = pr_refs(a.catalog_uri, ns, "orders") - before
    if code == 200:
        api.call("POST", f"/api/prs/{body['number']}/close", body={}, ok=None)
        open_prs.discard(body["number"])
    outcome("L3 failed LakeSail-path build cleans up its branch",
            "REFUSED" if code != 200 and not leaked else ("UNSAFE" if leaked else "INFO"),
            f"HTTP {code} {json.dumps(body)[:200]}; new pr_* branches left on orders: {sorted(leaked)}")


def _write_mor(spark, ns, name):
    spark.sql(f"CREATE TABLE {ns}.{name} (id BIGINT, status STRING) USING iceberg "
              "TBLPROPERTIES ('format-version'='2','write.delete.mode'='merge-on-read')")
    spark.sql(f"INSERT INTO {ns}.{name} VALUES (1,'paid'),(2,'cancelled'),(3,'paid')")
    spark.sql(f"DELETE FROM {ns}.{name} WHERE status = 'cancelled'")


if __name__ == "__main__":
    sys.exit(main())
