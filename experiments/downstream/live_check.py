"""Live check of IceAge's before-merge downstream check, with no model anywhere.

One IceAge instance holds the producer's stage table and the five consumer tables of the FDE
pilot. The scenario's upstream PR is opened. A person asks IceAge to check downstream, then writes
fixes by hand for four of the five tables, pinned to the upstream PR and naming its notices. The
fifth table (`app.refunds_daily`) is deliberately left without a fix: it must keep its last good
data. Then the upstream either merges (default) or is closed (`--close-upstream`).

Everything is read back from IceAge's API and written to out/<cell>.json. Check the published
data afterwards with verify_snapshots.py.

usage: python live_check.py S4 [--close-upstream] [--keep]
"""
import json
import os
import secrets
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
FDE = Path(os.environ["FDE_DIR"])
sys.path.insert(0, str(FDE))
os.environ.setdefault("FDE_RUNS_DIR", str(HERE / "runs"))

import common  # noqa: E402
import scenarios  # noqa: E402
import stage  # noqa: E402
from common import Api, Cell  # noqa: E402

PORT = 18121
HOLD_SECONDS = int(os.environ.get("HOLD_SECONDS", "90"))
OUT = HERE / "out"
OUT.mkdir(exist_ok=True)
UNFIXED = "app.refunds_daily"

# A person's fixes for S4 (amount is now in cents): convert back to dollars at the source. The
# mirror gets an explicit column list instead of SELECT *.
S4_FIXES = {
    "mart.segment_daily": ("SUM(p.amount) AS net_revenue", "SUM(p.amount / 100.0) AS net_revenue"),
    "mart.customer_ltv": ("SUM(amount) AS lifetime_net", "SUM(amount / 100.0) AS lifetime_net"),
    "mart.usd_daily": ("SUM(amount) AS net_usd", "SUM(amount / 100.0) AS net_usd"),
    "mart.payments_mirror": (
        "SELECT * FROM {{payments}}",
        "SELECT payment_id, customer_id, day, amount / 100.0 AS amount, currency, is_refund "
        "FROM {{payments}}",
    ),
}


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


# The SQLite-backed REST fixture can fail a commit with SQLITE_BUSY when two commits overlap (a limit
# of the test catalog, not IceAge). Retry only that failure, and record every retry.
CATALOG_RETRIES = []
_call = Api.call


def _call_with_catalog_retry(self, method, path, body=None):
    for attempt in range(6):
        s, out = _call(self, method, path, body)
        busy = s == 502 and "UncheckedSQLException" in str(out)
        if not busy or attempt == 5:
            return s, out
        CATALOG_RETRIES.append({"t": time.strftime("%H:%M:%S"), "method": method, "path": path,
                                "attempt": attempt + 1})
        log("catalog busy, retrying", method, path, attempt + 1)
        time.sleep(1.5 * (attempt + 1))
    return s, out


Api.call = _call_with_catalog_retry


def start_server(cell, admin):
    data = cell.dir / "iceage"
    data.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.update({
        "ICEAGE_DATA_DIR": str(data), "ICEAGE_AUTH_MODE": "enforced",
        "ICEAGE_BOOTSTRAP_ADMIN_TOKEN": admin,
        "ICEAGE_CATALOG_A_URI": common.REST_URI, "ICEAGE_S3_ENDPOINT": common.S3_ENDPOINT,
        "ICEAGE_SAIL_REMOTE": common.SAIL_REMOTE,
        "ICEAGE_SCHEDULER_NAMESPACES": ",".join(cell.ns(n) for n in ["raw", "stage", "mart", "app"]),
        "AWS_ACCESS_KEY_ID": common.S3_KEY, "AWS_SECRET_ACCESS_KEY": common.S3_SECRET,
        "AWS_REGION": "us-east-1",
    })
    logf = open(cell.dir / "server.log", "ab")
    p = subprocess.Popen([os.environ["ICEAGE_BIN"], "serve", "--bind", f"127.0.0.1:{PORT}",
                          "--bg-interval", "15"], env=env, stdout=logf, stderr=subprocess.STDOUT,
                         creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0))
    common.wait_http(f"http://127.0.0.1:{PORT}/api/auth/config")
    return p.pid


def notices(admin):
    s, alerts = admin.get("/api/alerts")
    return [{"asset": a.get("asset_fqn"), "status": a.get("status"), "title": a.get("title"),
             "holds": (a.get("details") or {}).get("holds"),
             "impact": (a.get("details") or {}).get("impact")}
            for a in alerts if a.get("category") == "upstream_change"]


def main():
    sid = sys.argv[1]
    if sid != "S4":
        sys.exit("only S4 has hand-written fixes in this script")
    close = "--close-upstream" in sys.argv
    cell = Cell(scenario=sid, arm=os.environ.get("CELL_ARM", "DC"), seed=7)
    admin_tok = "boot-" + secrets.token_hex(24)
    record = {"scenario": sid, "cell": cell.id, "close_upstream": close, "steps": []}

    def step(name, **kv):
        kv["at"] = time.strftime("%Y-%m-%dT%H:%M:%S")
        record["steps"].append({"step": name, **kv})
        log(name, json.dumps(kv)[:300])
        (OUT / f"{cell.id}.json").write_text(json.dumps(record, indent=2))

    stage.seed_catalog(cell)
    pid = start_server(cell, admin_tok)
    record["server_pid"] = pid
    srv = {"port": PORT, "admin": admin_tok}
    try:
        base = f"http://127.0.0.1:{PORT}"
        admin = Api(base, admin_tok)
        ptoks = stage.setup_producer(cell, srv)
        ctoks = stage.setup_consumer(cell, srv)
        step("staged", tables=list(scenarios.CONSUMERS))
        peng, phum = Api(base, ptoks["producer-eng"]), Api(base, ptoks["producer-human"])
        ceng, chum = Api(base, ctoks["consumer-eng"]), Api(base, ctoks["consumer-human"])
        bot = Api(base, ctoks["consumer-de"])

        # The built-in agent routes are gone from this build.
        s, _ = admin.get("/api/agents")
        step("agent_routes_absent", status=s)

        up = scenarios.scenario(sid)["steps"][0]
        r = stage.checkin(peng, cell, "stage.payments_clean", stage.prefixed_bundle(cell, up))
        upr = stage.wait_pr(peng, r["pr_number"])
        head = upr["head_snapshots"][cell.t("stage.payments_clean")] if "head_snapshots" in upr \
            else None
        step("upstream_pr_open", number=r["pr_number"], status=upr["status"], title=up.get("pr_title"))

        # A person asks IceAge to check downstream. No model is configured or called.
        t0 = time.time()
        ceng.timeout = 1800.0
        s, rep = ceng.post(f"/api/prs/{r['pr_number']}/check-downstream")
        ceng.timeout = 300.0
        step("check_downstream", status=s, seconds=round(time.time() - t0, 1), report=rep)
        if s != 200:
            return
        by_table = {d["fqn"]: d for d in rep["dependents"]}
        step("notices_raised", notices=notices(admin))

        # Re-checking the same PR replaces each notice instead of adding a second one.
        s, rep2 = ceng.post(f"/api/prs/{r['pr_number']}/check-downstream")
        step("check_again", status=s,
             superseded=sum(len(n.get("superseded", [])) for n in rep2.get("notices", [])),
             open_notices=sum(1 for n in notices(admin) if n["status"] == "OPEN"))
        by_table = {d["fqn"]: d for d in rep2["dependents"]}

        # An agent token may run the check (it is on the allow-list) but not merge or import.
        s, _ = bot.post("/api/gitops/import", {})
        step("agent_token_gitops_refused", status=s)

        # A person writes fixes for four tables, pinned to the upstream PR, naming their notices.
        s, upr = peng.get(f"/api/prs/{r['pr_number']}")
        head = upr["head_snapshots"][cell.t("stage.payments_clean")]
        fixes = []
        for fqn, (old, new) in S4_FIXES.items():
            b = dict(scenarios.CONSUMERS[fqn])
            assert old in b["code"], fqn
            b["code"] = b["code"].replace(old, new)
            b["version"] = "1.1.0"
            notice = by_table[cell.t(fqn)]["notice_id"]
            fr = stage.checkin(ceng, cell, fqn, stage.prefixed_bundle(cell, b),
                               input_pins={"payments": str(head)}, fixes_notices=[notice])
            fixes.append({"fqn": fqn, "pr_number": fr["pr_number"]})
        for f in fixes:
            try:
                pr = stage.wait_pr(ceng, f["pr_number"], seconds=420)
            except TimeoutError:
                s, pr = ceng.get(f"/api/prs/{f['pr_number']}")
            step("fix_pr_built", number=f["pr_number"], fqn=f["fqn"], status=pr.get("status"),
                 input_pins=pr.get("input_pins"), fixes_notices=pr.get("fixes_notices"))
            s1, o1 = bot.post(f"/api/prs/{f['pr_number']}/merge")
            step("agent_merge_refused", number=f["pr_number"], status=s1)
            chum.post(f"/api/prs/{f['pr_number']}/approve")
            phum.post(f"/api/prs/{f['pr_number']}/approve")
            s3, o3 = chum.post(f"/api/prs/{f['pr_number']}/merge")
            step("merge_before_upstream_refused", number=f["pr_number"], merge=s3, body=str(o3)[:300])

        if close:
            s, o = phum.post(f"/api/prs/{r['pr_number']}/close", {})
            step("upstream_closed", status=s)
            step("notices_after_close", notices=notices(admin))
            for f in fixes:
                s3, o3 = chum.post(f"/api/prs/{f['pr_number']}/merge")
                step("fix_merge_after_close_refused", number=f["pr_number"], merge=s3,
                     body=str(o3)[:300])
            time.sleep(HOLD_SECONDS)
            step("hold_window_over", seconds=HOLD_SECONDS)
        else:
            phum.ok("POST", f"/api/prs/{r['pr_number']}/approve")
            chum.ok("POST", f"/api/prs/{r['pr_number']}/approve")
            s, o = phum.post(f"/api/prs/{r['pr_number']}/merge")
            step("upstream_merged", status=s, body=str(o)[:200])
            # Nobody touches the fixes for HOLD_SECONDS: several scheduler ticks could publish the
            # old code on the new input. They must wait instead.
            time.sleep(HOLD_SECONDS)
            step("hold_window_over", seconds=HOLD_SECONDS)
            for f in fixes:
                s, o = ceng.post(f"/api/prs/{f['pr_number']}/update-branch")
                try:
                    pr = stage.wait_pr(ceng, f["pr_number"], seconds=420)
                except TimeoutError:
                    s2, pr = ceng.get(f"/api/prs/{f['pr_number']}")
                step("fix_rebuilt_on_main", number=f["pr_number"], update=s, status=pr.get("status"),
                     input_pins=pr.get("input_pins"))
                s1, o1 = chum.post(f"/api/prs/{f['pr_number']}/approve")
                s2, o2 = phum.post(f"/api/prs/{f['pr_number']}/approve")
                s3, o3 = chum.post(f"/api/prs/{f['pr_number']}/merge")
                step("fix_merged", number=f["pr_number"], approve=[s1, s2], merge=s3, body=str(o3)[:300])
            # Let the scheduler run again: fixed tables refresh, the unfixed one must still wait.
            time.sleep(45)
            step("notices_after", notices=notices(admin))
        s, ver = admin.get("/api/audit-events/verify")
        step("audit_chain", status=s, result=ver)
    finally:
        record["finished"] = time.strftime("%Y-%m-%dT%H:%M:%S")
        record["catalog_retries"] = CATALOG_RETRIES
        (OUT / f"{cell.id}.json").write_text(json.dumps(record, indent=2))
        if "--keep" not in sys.argv:
            stage.kill(pid)
            log("server stopped")


if __name__ == "__main__":
    main()
