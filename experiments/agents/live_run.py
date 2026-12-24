"""Live run of IceAge's experimental coordinator agent with a local model (native Ollama API).

One IceAge instance holds the producer's stage table and the five consumer tables of the FDE
pilot. The upstream PR of a pilot scenario is opened; then a human engineer asks the coordinator
to check downstream before merge. Everything is read back from IceAge's API.

usage: python live_run.py <S1|S4|...> [--model qwen3.5:9b] [--keep]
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

PORT = 18120
HOLD_SECONDS = int(os.environ.get("HOLD_SECONDS", "90"))
OUT = HERE / "out"
OUT.mkdir(exist_ok=True)


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


# The SQLite-backed REST fixture fails a commit with SQLITE_BUSY when two commits overlap (an
# infrastructure limit of the test catalog, not IceAge). Retry only that failure, and record every
# retry so the results show it.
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


def main():
    sid = sys.argv[1]
    model = sys.argv[sys.argv.index("--model") + 1] if "--model" in sys.argv else "qwen3.5:9b"
    cell = Cell(scenario=sid, arm=os.environ.get("CELL_ARM", "AG"), seed=7)
    admin_tok = "boot-" + secrets.token_hex(24)
    record = {"scenario": sid, "model": model, "cell": cell.id, "steps": []}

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

        up = scenarios.scenario(sid)["steps"][0]
        r = stage.checkin(peng, cell, "stage.payments_clean", stage.prefixed_bundle(cell, up))
        upr = stage.wait_pr(peng, r["pr_number"])
        step("upstream_pr_open", number=r["pr_number"], status=upr["status"], title=up.get("pr_title"))

        s, out = admin.put("/api/agents/config", {
            "enabled": True, "provider": "ollama", "model": model, "max_output_tokens": 16000,
            "request_timeout_secs": 1800,
            **({"base_url": os.environ["AGENT_BASE_URL"]} if os.environ.get("AGENT_BASE_URL") else {})})
        step("configure", status=s, config=out.get("config"))
        s, out = bot.put("/api/agents/config", {"enabled": True, "provider": "openai_compatible",
                                                 "base_url": "http://127.0.0.1:11434/v1", "model": "x"})
        step("agent_token_configure_refused", status=s)
        # Agent tokens may only do the writes on IceAge's allow-list; GitOps import is not on it.
        s, out = bot.post("/api/gitops/import", {})
        step("agent_token_gitops_refused", status=s, code=(out or {}).get("code") if isinstance(out, dict) else None)
        s, out = admin.post("/api/agents/test")
        step("connection_test", status=s, result=out)

        t0 = time.time()
        ceng.timeout = 2400.0
        s, rep = ceng.post(f"/api/prs/{r['pr_number']}/coordinate")
        ceng.timeout = 300.0
        step("coordinate", status=s, seconds=round(time.time() - t0, 1), report=rep)
        if s != 200:
            return
        fixes = rep.get("fix_prs", [])
        s, alerts = admin.get("/api/alerts")
        step("notices_raised", notices=[{
            "asset": a.get("asset_fqn"), "status": a.get("status"),
            "holds": (a.get("details") or {}).get("holds"),
            "pr_id_recorded": bool(((a.get("details") or {}).get("upstream") or {}).get("pr_id")),
            "marked_model_written": str(a.get("message", "")).startswith("[model-written, unverified]"),
        } for a in alerts if a.get("category") == "upstream_change"])
        for f in fixes:
            try:
                pr = stage.wait_pr(ceng, f["pr_number"], seconds=420)
            except TimeoutError:
                s, pr = ceng.get(f"/api/prs/{f['pr_number']}")
            step("fix_pr_built", number=f["pr_number"], fqn=f["fqn"], status=pr.get("status"),
                 author=pr.get("author"), input_pins=pr.get("input_pins"),
                 fixes_notices=pr.get("fixes_notices"),
                 gates=[{"name": w.get("name"), "status": w.get("status")} for w in pr.get("workflow_runs", [])])
            # The agent cannot approve; a human reviews.
            s1, o1 = bot.post(f"/api/prs/{f['pr_number']}/merge")
            step("agent_merge_refused", number=f["pr_number"], status=s1, body=str(o1)[:200])
            s2, o2 = chum.post(f"/api/prs/{f['pr_number']}/approve")
            s3, o3 = chum.post(f"/api/prs/{f['pr_number']}/merge")
            step("merge_before_upstream", number=f["pr_number"], approve=s2, merge=s3, body=str(o3)[:300])
        # The upstream change merges (two people approve). Then nobody touches the fixes for
        # HOLD_SECONDS, so the scheduler has several ticks in which it could publish the old code
        # on the new input; then each fix is rebuilt on main and merged.
        if "--close-upstream" in sys.argv:
            # The upstream team abandons the change: its notices must be released at once, with an
            # alert, and the pinned fixes can never merge.
            s, o = phum.post(f"/api/prs/{r['pr_number']}/close", {})
            step("upstream_closed", status=s)
            s, alerts = admin.get("/api/alerts")
            step("notices_after_close", notices=[{
                "asset": a.get("asset_fqn"), "status": a.get("status"), "title": a.get("title"),
                "holds": (a.get("details") or {}).get("holds")}
                for a in alerts if a.get("category") == "upstream_change"])
            for f in fixes:
                chum.post(f"/api/prs/{f['pr_number']}/approve")
                s3, o3 = chum.post(f"/api/prs/{f['pr_number']}/merge")
                step("fix_merge_after_close_refused", number=f["pr_number"], merge=s3, body=str(o3)[:300])
            time.sleep(HOLD_SECONDS)
            step("hold_window_over", seconds=HOLD_SECONDS)
        else:
            phum.ok("POST", f"/api/prs/{r['pr_number']}/approve")
            chum.ok("POST", f"/api/prs/{r['pr_number']}/approve")
            s, o = phum.post(f"/api/prs/{r['pr_number']}/merge")
            step("upstream_merged", status=s, body=str(o)[:200])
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
            s, alerts = admin.get("/api/alerts")
            step("notices_after", notices=[{"asset": a.get("asset_fqn"), "status": a.get("status"),
                                             "title": a.get("title")} for a in alerts
                                            if a.get("category") == "upstream_change"])
    finally:
        record["finished"] = time.strftime("%Y-%m-%dT%H:%M:%S")
        record["catalog_retries"] = CATALOG_RETRIES
        (OUT / f"{cell.id}.json").write_text(json.dumps(record, indent=2))
        if "--keep" not in sys.argv:
            stage.kill(pid)
            log("server stopped")


if __name__ == "__main__":
    main()
