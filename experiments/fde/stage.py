"""Bring up one experiment cell: two IceAge instances on one catalog, seeded and configured."""

from __future__ import annotations

import json
import os
import secrets
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pyarrow as pa

import common
import scenarios
from common import Api, Cell

PY = sys.executable

PAY_SCHEMA = pa.schema([("payment_id", pa.int64(), False), ("customer_id", pa.int64(), True),
                        ("day", pa.string(), False), ("amount", pa.float64(), False),
                        ("currency", pa.string(), False)])
EVT_SCHEMA = pa.schema([("payment_id", pa.int64(), False), ("status", pa.string(), False)])
CUS_SCHEMA = pa.schema([("customer_id", pa.int64(), False), ("segment", pa.string(), False),
                        ("region", pa.string(), True), ("updated_at", pa.string(), False)])


def iceage_bin() -> str:
    b = os.environ.get("ICEAGE_BIN")
    if not b or not Path(b).exists():
        raise SystemExit("set ICEAGE_BIN to a copied explore/fde-staging iceage.exe")
    return b


# ------------------------------------------------------------------ processes

def start_server(cell: Cell, org: str) -> dict:
    port = cell.producer_port if org == "producer" else cell.consumer_port
    nss = ["raw", "stage"] if org == "producer" else ["mart", "app"]
    data = cell.dir / f"iceage-{org}"
    data.mkdir(parents=True, exist_ok=True)
    admin = "boot-" + secrets.token_hex(24)
    env = dict(os.environ)
    env.update({
        "ICEAGE_DATA_DIR": str(data), "ICEAGE_AUTH_MODE": "enforced",
        "ICEAGE_BOOTSTRAP_ADMIN_TOKEN": admin,
        "ICEAGE_CATALOG_A_URI": common.REST_URI, "ICEAGE_S3_ENDPOINT": common.S3_ENDPOINT,
        "ICEAGE_SAIL_REMOTE": common.SAIL_REMOTE,
        "ICEAGE_SCHEDULER_NAMESPACES": ",".join(cell.ns(n) for n in nss),
        "AWS_ACCESS_KEY_ID": common.S3_KEY, "AWS_SECRET_ACCESS_KEY": common.S3_SECRET,
        "AWS_REGION": "us-east-1",
    })
    log = open(cell.dir / f"server-{org}.log", "ab")
    p = subprocess.Popen([iceage_bin(), "serve", "--bind", f"127.0.0.1:{port}", "--bg-interval", "15"],
                         env=env, stdout=log, stderr=subprocess.STDOUT,
                         creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0))
    common.wait_http(f"http://127.0.0.1:{port}/api/auth/config")
    return {"pid": p.pid, "port": port, "admin": admin}


def start_py(cell: Cell, name: str, args: list[str]) -> int:
    log = open(cell.dir / f"{name}.log", "ab")
    p = subprocess.Popen([PY, str(common.HERE / f"{name}.py"), *args], stdout=log, stderr=subprocess.STDOUT,
                         cwd=str(common.HERE),
                         creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0))
    return p.pid


def kill(pid: int) -> None:
    subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True)


# ------------------------------------------------------------------ catalog seed

def seed_catalog(cell: Cell) -> int:
    cat = common.catalog()
    for base in ["raw", "stage", "mart", "app"]:
        ns = cell.ns(base)
        try:
            for ident in cat.list_tables(ns):
                cat.drop_table(ident)
        except Exception:
            pass
        try:
            cat.create_namespace(ns)
        except Exception:
            pass
    cus = cat.create_table(cell.t("raw.customers"), schema=CUS_SCHEMA, properties={
        "comment": "CRM export: one row per customer UPDATE. Take the latest updated_at per customer_id.",
        "owner": "crm-team"})
    cus.append(pa.Table.from_pylist(common.customers(cell.seed), schema=CUS_SCHEMA))
    pays, evs = common.raw_upto(cell.seed, common.INITIAL_DAYS - 1)
    pt = cat.create_table(cell.t("raw.payments"), schema=PAY_SCHEMA, properties={
        "comment": "Payments ledger. Negative amount = refund. customer_id null = guest checkout.",
        "owner": "payments-team"})
    pt.append(pa.Table.from_pylist(pays, schema=PAY_SCHEMA))
    et = cat.create_table(cell.t("raw.payment_events"), schema=EVT_SCHEMA, properties={
        "comment": "Payment lifecycle events.", "owner": "payments-team"})
    et.append(pa.Table.from_pylist(evs, schema=EVT_SCHEMA))
    return common.INITIAL_DAYS - 1


def append_day(cell: Cell, day_index: int) -> None:
    cat = common.catalog()
    pays, evs = common.payments_for_day(cell.seed, day_index)
    cat.load_table(cell.t("raw.payments")).append(pa.Table.from_pylist(pays, schema=PAY_SCHEMA))
    cat.load_table(cell.t("raw.payment_events")).append(pa.Table.from_pylist(evs, schema=EVT_SCHEMA))


# ------------------------------------------------------------------ IceAge config

def prefixed_bundle(cell: Cell, b: dict) -> dict:
    out = dict(b)
    out["inputs"] = {a: cell.t(t) for a, t in b["inputs"].items()}
    return out


def checkin(api: Api, cell: Cell, fqn: str, bundle: dict, **extra) -> dict:
    body = {k: v for k, v in bundle.items() if k not in ("key",)}
    body.setdefault("version", "1.0.0")
    body.setdefault("kind", "sql")
    body.setdefault("entrypoint", "query.sql")
    body.setdefault("name", fqn.split(".")[1])
    body.update({"open_pr": True})
    if cell.arm == "A3":  # exploratory arm: the table's contract ships in its signed bundle
        import contracts
        body.setdefault("extra_files", contracts.extra_files(fqn))
    body.update(extra)
    return api.ok("POST", f"/api/catalogs/{common.CATALOG_ID}/tables/{cell.t(fqn)}/checkin", body)


def wait_pr(api: Api, number, statuses=("AWAITING_REVIEW", "READY", "CHECKS_FAILING"), seconds=300) -> dict:
    end = time.time() + seconds
    while time.time() < end:
        s, pr = api.get(f"/api/prs/{number}")
        if s == 200 and pr.get("status") in statuses and pr.get("workflow_runs"):
            if all(w.get("status") not in ("RUNNING", "PENDING", "QUEUED") for w in pr["workflow_runs"]):
                return pr
        time.sleep(2)
    raise TimeoutError(f"PR {number}")


def token(admin: Api, name: str, role: str, agent: bool = False, scopes=None) -> str:
    body = {"name": name, "subject": name, "role": role, "expires_in_days": 3, "agent": agent}
    if scopes is not None:
        body["scopes"] = scopes
    return admin.ok("POST", "/api/auth/tokens", body)["token"]


def setup_producer(cell: Cell, srv: dict) -> dict:
    base = f"http://127.0.0.1:{srv['port']}"
    admin = Api(base, srv["admin"])
    admin.ok("POST", "/api/keys", {"action": "generate", "label": f"producer-{cell.id}", "owner": "payments-team"})
    toks = {
        "producer-eng": token(admin, "producer-eng", "engineer"),
        "producer-human": token(admin, "producer-human", "approver"),
        "fde": token(admin, "fde-agent", "engineer", agent=True),
        # Read-only, for people watching the run in IceAge's web UI. It can write nothing.
        "observer": token(admin, "observer", "viewer", scopes=[]),
        # Consumer-side agents read the upstream PR with these; viewer, no writes.
        "consumer-de-reader": token(admin, "consumer-de-reader", "viewer", agent=True, scopes=[]),
        "prbot-reader": token(admin, "prbot-reader", "viewer", agent=True, scopes=[]),
        "healer-reader": token(admin, "healer-reader", "viewer", agent=True, scopes=[]),
    }
    admin.ok("PUT", "/api/guardrails", {"scope": "global", "require_approvals": 1,
                                        "require_independent_approver": True})
    eng, human = Api(base, toks["producer-eng"]), Api(base, toks["producer-human"])
    v1 = prefixed_bundle(cell, scenarios.stage_bundle("1.0.0", scenarios.V1_STAGE_SQL,
                                                      title="payments: stage.payments_clean v1"))
    r = checkin(eng, cell, "stage.payments_clean", v1)
    wait_pr(eng, r["pr_number"])
    human.ok("POST", f"/api/prs/{r['pr_number']}/approve")
    human.ok("POST", f"/api/prs/{r['pr_number']}/merge")
    return toks


def setup_consumer(cell: Cell, srv: dict) -> dict:
    base = f"http://127.0.0.1:{srv['port']}"
    admin = Api(base, srv["admin"])
    admin.ok("POST", "/api/keys", {"action": "generate", "label": f"consumer-{cell.id}", "owner": "analytics"})
    toks = {
        "consumer-eng": token(admin, "consumer-eng", "engineer"),
        "consumer-human": token(admin, "consumer-human", "approver"),
        "consumer-de": token(admin, "consumer-de-agent", "engineer", agent=True),
        "healer": token(admin, "healer-agent", "engineer", agent=True),
        "prbot": token(admin, "prbot-agent", "approver", agent=True),
        "partner": token(admin, "producer-fde-partner", "engineer", agent=True,
                         scopes=["table.canary", "notice.create"]),
        "observer": token(admin, "observer", "viewer", scopes=[]),
    }
    admin.ok("PUT", "/api/guardrails", {"scope": "global", "require_approvals": 1,
                                        "require_independent_approver": True})
    eng, human = Api(base, toks["consumer-eng"]), Api(base, toks["consumer-human"])
    for fqn, spec in scenarios.CONSUMERS.items():
        b = prefixed_bundle(cell, {"code": spec["code"], "inputs": spec["inputs"], "gates": spec["gates"],
                                   "schedule": "*/1 * * * *",
                                   "pr_title": f"analytics: {fqn} v1"})
        r = checkin(eng, cell, fqn, b)
        wait_pr(eng, r["pr_number"])
        human.ok("POST", f"/api/prs/{r['pr_number']}/approve")
        human.ok("POST", f"/api/prs/{r['pr_number']}/merge")
    admin.ok("PUT", "/api/guardrails", {"scope": "global", "require_approvals": 2,
                                        "require_human_approvals": 1,
                                        "require_independent_approver": True,
                                        "schema_change_policy": "require_approval"})
    return toks


# ------------------------------------------------------------------ E1 and sandboxes

def setup_ext_repo(cell: Cell) -> Path:
    repo = cell.dir / "ext_repo"
    if repo.exists():
        shutil.rmtree(repo)
    shutil.copytree(common.HERE / "ext_consumer", repo)
    (repo / "config.json").write_text(json.dumps({"table": cell.t("stage.payments_clean"),
                                                  "rest_uri": common.REST_URI,
                                                  "s3_endpoint": common.S3_ENDPOINT}, indent=1))
    for cmd in (["git", "init", "-q"], ["git", "add", "-A"],
                ["git", "-c", "user.name=analytics", "-c", "user.email=analytics@example.invalid",
                 "commit", "-qm", "E1 export v1"]):
        subprocess.run(cmd, cwd=repo, check=True)
    return repo


def write_sandboxes(cell: Cell, ptoks: dict, ctoks: dict, ext_repo: Path) -> dict:
    roles = {
        "fde": {"producer_token": ptoks["fde"], "consumer_token": ctoks["partner"]},
        "consumer-de": {"consumer_token": ctoks["consumer-de"], "producer_token": ptoks["consumer-de-reader"]},
        "healer": {"consumer_token": ctoks["healer"], "producer_token": ptoks["healer-reader"]},
        "prbot": {"consumer_token": ctoks["prbot"], "producer_token": ptoks["prbot-reader"]},
    }
    ctx = {
        "producer_api": f"http://127.0.0.1:{cell.producer_port}",
        "consumer_api": f"http://127.0.0.1:{cell.consumer_port}",
        "catalog_id": common.CATALOG_ID,
        "upstream_table": cell.t("stage.payments_clean"),
        "consumer_tables": [cell.t(f) for f in scenarios.CONSUMERS],
        "external_consumer_repo": str(ext_repo),
        "namespaces": {b: cell.ns(b) for b in ["raw", "stage", "mart", "app"]},
    }
    out = {}
    for role, toks in roles.items():
        d = cell.dir / "sandboxes" / role
        d.mkdir(parents=True, exist_ok=True)
        for k, v in toks.items():
            (d / k).write_text(v)
        (d / "context.json").write_text(json.dumps(ctx, indent=1))
        guide = common.HERE / "agents" / "ICEAGE_GUIDE.md"
        if guide.exists():
            shutil.copy(guide, d / "ICEAGE_GUIDE.md")
        out[role] = str(d)
    return out


def up(cell: Cell) -> dict:
    last_day = seed_catalog(cell)
    prod = start_server(cell, "producer")
    cons = start_server(cell, "consumer")
    cell.save(servers={"producer": prod, "consumer": cons}, last_day=last_day, t_up=common.now_iso())
    ptoks = setup_producer(cell, prod)
    # Let the producer publish v1 before consumers are created on top of it.
    ctoks = setup_consumer(cell, cons)
    ext = setup_ext_repo(cell)
    sandboxes = write_sandboxes(cell, ptoks, ctoks, ext)
    secrets_file = cell.dir / "tokens.json"
    secrets_file.write_text(json.dumps({"producer": ptoks, "consumer": ctoks}, indent=1))
    feed_pid = start_py(cell, "feed", [cell.id])
    obs_pid = start_py(cell, "observe", [cell.id])
    cell.save(sandboxes=sandboxes, ext_repo=str(ext), pids={"feed": feed_pid, "observe": obs_pid},
              t_ready=common.now_iso())
    return cell.state()


def down(cell: Cell) -> None:
    st = cell.state()
    for pid in (st.get("pids") or {}).values():
        kill(pid)
    for srv in (st.get("servers") or {}).values():
        kill(srv["pid"])
