#!/usr/bin/env python3
"""Record a real IceAge run for the static replay demo at https://iceage-git.pages.dev/demo/.

(Not the video recorder: that is scripts/record_demo.py.)

The replay demo is the real IceAge web UI, built with `npm run build:demo`, whose API client
reads from the file this script writes instead of talking to a server. Every response in that
file was returned by a real IceAge server during this run; nothing is typed in by hand.

What it does:

1. Checks the server holds a fresh `demo seed-multibranch` and nothing else.
2. Captures every GET the UI makes (plus the default SQL preview of each table) as state s0.
3. Performs the recorded actions in order, as the identities shown below, and keeps each real
   HTTP status and body. After each action it captures the full set of GETs again as a new state.
4. Optionally (--adoption) creates `legacy.orders_daily` with PyIceberg outside IceAge, the way
   docs/ADOPTING.md does, and records IceAge picking up its history and a PR that attaches code.
5. Scrubs tokens, e-mail addresses and local paths, and writes web/src/demo/recording.json.

Before running it, start from nothing:

    docker compose -f docker-compose.quickstart.yml down -v
    docker compose -f docker-compose.quickstart.yml up -d minio minio-init iceberg-rest iceberg-rest-b sail
    # start `iceage serve --bind 127.0.0.1:18095` natively with an empty ICEAGE_DATA_DIR
    python scripts/record-demo.py --seed [--adoption]

Only the Python standard library is needed (plus Docker and a PyIceberg image for --adoption).
"""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUT = ROOT / "web" / "src" / "demo" / "recording.json"

FEAT_BRANCH = "feat_v2_enrichment"
HOTFIX_BRANCH = "hotfix_bad_nulls"
MART = "mart.orders_revenue"
REVERT_REASON = "Roll back v2.0.0: avg_order_value is not signed off by finance yet"

# Identities used in the recording. "" means no identity headers, which a dev-mode server
# treats as the local-dev admin, exactly what someone running the quickstart sees.
ADMIN = ("", "")
REVIEWER = ("data-steward", "approver")
AUTHOR = ("iceage-release-bot", "approver")
LEGACY_TEAM = ("legacy-team", "engineer")
IDENTITIES = [ADMIN, REVIEWER, AUTHOR, LEGACY_TEAM]

LEGACY_SCRIPT = '''
import pyarrow as pa
from pyiceberg.catalog import load_catalog
cat = load_catalog("site-a", **{
    "type": "rest", "uri": "http://iceberg-rest:8181",
    "s3.endpoint": "http://minio:9000", "s3.access-key-id": "admin",
    "s3.secret-access-key": "password", "s3.region": "us-east-1", "s3.path-style-access": "true",
})
try:
    cat.create_namespace("legacy")
except Exception:
    pass
schema = pa.schema([("day", pa.string()), ("orders", pa.int64()), ("revenue", pa.float64())])
tbl = cat.create_table("legacy.orders_daily", schema=schema)
for day, orders, revenue in [("2026-12-18", 2, 400.0), ("2026-12-19", 2, 600.0), ("2026-12-20", 2, 1000.0)]:
    tbl.append(pa.table({"day": [day], "orders": [orders], "revenue": [revenue]}, schema=schema))
tbl = cat.load_table("legacy.orders_daily")
print("snapshots", len(tbl.metadata.snapshots), "rows", tbl.scan().to_arrow().num_rows)
'''

ADOPTION_PR = {
    "catalog_id": "site-a",
    "title": "Adopt legacy.orders_daily: attach the code that builds it",
    "targets": ["legacy.orders_daily"],
    "kind": "sql",
    "entrypoint": "query.sql",
    "version": "1.0.0",
    "inputs": {"orders": "raw.orders"},
    "code": "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue "
    "FROM {{orders}} GROUP BY day ORDER BY day",
}


class Server:
    def __init__(self, base: str) -> None:
        self.base = base.rstrip("/")

    def call(self, method: str, path: str, body: object | None = None,
             who: tuple[str, str] = ADMIN, timeout: float = 120) -> tuple[int, object]:
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method)
        req.add_header("Accept", "application/json")
        if data is not None:
            req.add_header("Content-Type", "application/json")
        if who[0]:
            req.add_header("X-IceAge-Actor", who[0])
        if who[1]:
            req.add_header("X-IceAge-Role", who[1])
        try:
            with urllib.request.urlopen(req, timeout=timeout) as res:
                status, raw = res.status, res.read()
        except urllib.error.HTTPError as err:
            status, raw = err.code, err.read()
        text = raw.decode("utf-8", "replace")
        try:
            return status, json.loads(text) if text else None
        except json.JSONDecodeError:
            return status, text

    def get(self, path: str, who: tuple[str, str] = ADMIN) -> object:
        status, body = self.call("GET", path, who=who)
        if status != 200:
            raise SystemExit(f"GET {path} returned {status}: {body}")
        return body


def q(value: str) -> str:
    """Same encoding as the UI's encodeURIComponent."""
    return urllib.parse.quote(value, safe="-_.!~*'()")


def as_list(data: object, key: str) -> list:
    if isinstance(data, list):
        return data
    if isinstance(data, dict) and isinstance(data.get(key), list):
        return data[key]
    return []


# --------------------------------------------------------------------------------------------
# Scrubbing
# --------------------------------------------------------------------------------------------

EMAIL = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
PAT = re.compile(r"iceage_pat_[A-Za-z0-9_\-]+")
WIN_PATH = re.compile(r"(?<![A-Za-z])[A-Za-z]:[\\/]+(?:[^\\/\"'\s]+[\\/]+)*")
HOME_PATH = re.compile(r"(?<![A-Za-z0-9:/])/(?:home|Users)/[^/\"'\s]+/(?:[^/\"'\s]+/)*")
SECRET_KEYS = {"token", "secret", "password", "secret_access_key", "plaintext", "bootstrap_token"}


def scrub_text(text: str, extra: list[str]) -> str:
    for value in extra:
        if value:
            text = text.replace(value, "[redacted]")
    text = PAT.sub("iceage_pat_[redacted]", text)
    text = EMAIL.sub("[email redacted]", text)
    text = WIN_PATH.sub("<data-dir>/", text)
    text = HOME_PATH.sub("<data-dir>/", text)
    return text


def scrub(value: object, extra: list[str]) -> object:
    if isinstance(value, str):
        return scrub_text(value, extra)
    if isinstance(value, list):
        return [scrub(v, extra) for v in value]
    if isinstance(value, dict):
        out = {}
        for k, v in value.items():
            if k.lower() in SECRET_KEYS and isinstance(v, str) and v:
                out[k] = "[redacted]"
            else:
                out[k] = scrub(v, extra)
        return out
    return value


# --------------------------------------------------------------------------------------------
# Recording
# --------------------------------------------------------------------------------------------


class Recorder:
    def __init__(self, server: Server) -> None:
        self.s = server
        self.bodies: dict[str, object] = {}
        self.states: list[dict] = []
        self.actions: list[dict] = []
        self.extra_secrets = [os.environ.get("ICEAGE_BOOTSTRAP_ADMIN_TOKEN", "")]

    def blob(self, body: object) -> str:
        body = scrub(body, self.extra_secrets)
        key = hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()[:16]
        self.bodies.setdefault(key, body)
        return key

    def capture(self, state_id: str, label: str) -> None:
        """Capture every GET the UI makes in this state."""
        print(f"  capturing {state_id}: {label}")
        responses: dict[str, dict] = {}

        def rec(method: str, path: str, body: object | None = None,
                who: tuple[str, str] = ADMIN, key: str | None = None) -> object:
            status, data = self.s.call(method, path, body, who=who)
            responses[key or f"{method} {path}"] = {"status": status, "body": self.blob(data)}
            return data

        for path in [
            "/api/healthz", "/api/catalogs", "/api/storage-routes", "/api/prs", "/api/workflows",
            "/api/workflow-runs", "/api/git-repos", "/api/integrations", "/api/asset-health",
            "/api/migrations", "/api/guardrails", "/api/hooks", "/api/hook-executions",
            "/api/keys", "/api/alerts", "/api/webhooks", "/api/plugins", "/api/channels",
            "/api/scheduler/status", "/api/audit-events/verify", "/api/auth/config",
            "/api/auth/role-bindings", "/api/auth/tokens", "/api/audit-events?limit=12",
            "/api/audit-events?limit=100", "/api/gitops/bundle",
        ]:
            rec("GET", path)
        for who in IDENTITIES:
            rec("GET", "/api/auth/me", who=who, key=f"GET /api/auth/me @{who[0]}")

        for cat in as_list(self.s.get("/api/catalogs"), "catalogs"):
            cid = cat["id"]
            rec("GET", f"/api/asset-health?catalog={q(cid)}")
            tree = rec("GET", f"/api/catalogs/{q(cid)}/tree")
            rec("GET", f"/api/catalogs/{q(cid)}/lineage")
            for ns in (tree or {}).get("namespaces", []):
                for asset in ns.get("assets", []):
                    fqn = asset["fqn"]
                    rec("GET", f"/api/catalogs/{q(cid)}/tables/{q(fqn)}")
                    rec("GET", f"/api/catalogs/{q(cid)}/lineage/blast-radius/{q(fqn)}")
                    rec("GET", f"/api/asset-health/{q(fqn)}")
                    sql = {"sql": f"SELECT * FROM {fqn} LIMIT 50"}
                    path = f"/api/catalogs/{q(cid)}/tables/{q(fqn)}/sql"
                    rec("POST", path, sql, key=f"POST {path} {json.dumps(sql, sort_keys=True)}")

        for pr in as_list(self.s.get("/api/prs"), "prs"):
            rec("GET", f"/api/prs/{q(pr['id'])}")
        for run in as_list(self.s.get("/api/workflow-runs"), "runs"):
            rec("GET", f"/api/workflow-runs/{q(run['id'])}")
        for ch in as_list(self.s.get("/api/channels"), "channels"):
            rec("GET", f"/api/channels/{q(ch['id'])}")
        for integ in as_list(self.s.get("/api/integrations"), "integrations"):
            rec("GET", f"/api/integrations/{q(integ['id'])}/runs")
        for repo in as_list(self.s.get("/api/git-repos"), "repos"):
            commits = as_list(rec("GET", f"/api/git-repos/{q(repo['id'])}/commits"), "commits")
            for newer, older in zip(commits, commits[1:]):
                params = urllib.parse.urlencode({"base": older["sha"], "head": newer["sha"]})
                rec("GET", f"/api/git-repos/{q(repo['id'])}/diff?{params}")

        self.states.append({"id": state_id, "label": label, "responses": responses})

    def act(self, action_id: str, label: str, method: str, path: str, body: object,
            who: tuple[str, str], expect: int, kind: str = "ui", match: dict | None = None) -> object:
        status, data = self.s.call(method, path, body, who=who)
        print(f"  {action_id}: {method} {path} as {who[0] or 'local-dev'} -> {status}")
        if status != expect:
            raise SystemExit(f"{action_id}: expected HTTP {expect}, got {status}: {data}")
        from_state = self.states[-1]["id"]
        to_state = f"s{len(self.states)}"
        self.actions.append({
            "id": action_id, "label": label, "kind": kind, "from": from_state, "to": to_state,
            "method": method, "path": path, "actor": who[0], "role": who[1],
            "request_body": scrub(body, self.extra_secrets), "match": match or {},
            "status": status, "body": self.blob(data),
        })
        wait_for_runs(self.s)
        self.capture(to_state, f"after: {label}")
        return data


def wait_for_runs(server: Server, seconds: float = 60) -> None:
    """Let PR CI runs that were queued by an action finish before capturing."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        runs = as_list(server.get("/api/workflow-runs"), "runs")
        if not any(r.get("status") in ("QUEUED", "RUNNING", "PENDING") for r in runs):
            return
        time.sleep(1)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--api-url", default="http://127.0.0.1:18095")
    ap.add_argument("--seed", action="store_true", help="POST /api/demo/seed-multibranch first")
    ap.add_argument("--adoption", action="store_true",
                    help="also record adopting a table written by PyIceberg (needs Docker)")
    ap.add_argument("--pyiceberg-image", default=None,
                    help="any image with pyiceberg 0.12 and pyarrow (required with --adoption)")
    ap.add_argument("--network", default="iceage-quickstart_default")
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = ap.parse_args()
    if args.adoption and not args.pyiceberg_image:
        ap.error("--adoption needs --pyiceberg-image: any image with pyiceberg 0.12 and pyarrow, "
                 "for example one built FROM python:3.12-slim with "
                 "`pip install pyiceberg==0.12.0 pyarrow`")

    server = Server(args.api_url)
    health = server.get("/api/healthz")
    print(f"IceAge {health.get('version')} at {args.api_url}")

    if args.seed:
        status, body = server.call("POST", "/api/demo/seed-multibranch", {"catalog_id": "site-a"}, timeout=600)
        if status != 200:
            raise SystemExit(f"seed failed: {status} {body}")
        wait_for_runs(server)

    prs = {p["number"]: p for p in as_list(server.get("/api/prs"), "prs")}
    if sorted(prs) != [1, 2] or prs[1]["status"] != "READY" or prs[2]["status"] != "CHECKS_FAILING":
        raise SystemExit("Expected a fresh seed: PR #1 READY and PR #2 CHECKS_FAILING only. "
                         "Wipe the stack and data dir, then run with --seed.")
    pr1, pr2 = prs[1], prs[2]
    detail = server.get(f"/api/catalogs/site-a/tables/{q(MART)}")
    main_ref = next(r for r in detail.get("refs", []) if r["name"] == "main")
    v1_snapshot = str(pr1["base_snapshots"][MART])
    lts = next(c for c in as_list(server.get("/api/channels"), "channels")
               if c.get("channel_name") == "v1-lts")

    rec = Recorder(server)
    rec.capture("s0", "fresh demo seed-multibranch")

    rec.act("merge-hotfix", "Merge PR #2 (hotfix with nulls)", "POST",
            f"/api/prs/{q(pr2['id'])}/merge", {}, REVIEWER, 422)
    # The UI hides the break-glass button for a branch with an open PR, so this is recorded as an
    # event: the same API call an admin could make with curl or the CLI.
    rec.act("fast-forward-hotfix", "Admin calls the fast-forward API for hotfix_bad_nulls", "POST",
            f"/api/catalogs/site-a/tables/{q(MART)}/branches/{HOTFIX_BRANCH}/fast-forward",
            {"expected_main_snapshot": str(main_ref["snapshot_id"])}, ADMIN, 409, kind="event")
    rec.act("self-approve", "Author approves their own PR #1", "POST",
            f"/api/prs/{q(pr1['id'])}/approve", {}, AUTHOR, 403)
    rec.act("approve", "Reviewer approves PR #1", "POST",
            f"/api/prs/{q(pr1['id'])}/approve", {}, REVIEWER, 200)
    rec.act("merge-v2", "Merge PR #1 (v2.0.0)", "POST",
            f"/api/prs/{q(pr1['id'])}/merge", {}, REVIEWER, 200)
    rec.act("backport-lts", "Refresh the v1-lts channel", "POST",
            f"/api/channels/{q(lts['id'])}/backport", {"trigger_kind": "manual"}, ADMIN, 200)
    rec.act("revert", "Revert mart.orders_revenue to v1 with a reason", "POST",
            f"/api/catalogs/site-a/tables/{q(MART)}/revert",
            {"snapshot_id": v1_snapshot, "hold": False, "reason": REVERT_REASON}, ADMIN, 200,
            match={"snapshot_id": v1_snapshot, "hold": False})

    if args.adoption:
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "create_legacy.py").write_text(LEGACY_SCRIPT)
            env = dict(os.environ, MSYS_NO_PATHCONV="1")
            out = subprocess.run(
                ["docker", "run", "--rm", "--network", args.network, "-v", f"{tmp}:/adopt",
                 "--entrypoint", "python", args.pyiceberg_image, "/adopt/create_legacy.py"],
                capture_output=True, text=True, env=env, check=False)
            print("  pyiceberg:", out.stdout.strip() or out.stderr.strip()[-400:])
            if out.returncode != 0:
                raise SystemExit("creating legacy.orders_daily with PyIceberg failed")
        time.sleep(2)
        rec.actions.append({
            "id": "legacy-write", "label": "A PyIceberg job creates legacy.orders_daily (outside IceAge)",
            "kind": "event", "from": rec.states[-1]["id"], "to": f"s{len(rec.states)}",
            "method": "", "path": "", "actor": "", "role": "", "request_body": None, "match": {},
            "status": 0, "body": rec.blob({"pyiceberg": "3 appends to legacy.orders_daily"}),
        })
        rec.capture(f"s{len(rec.states)}", "after: PyIceberg writes legacy.orders_daily")
        pr3 = rec.act("open-adoption-pr", "Legacy team opens PR #3 to attach code", "POST",
                      "/api/prs", ADOPTION_PR, LEGACY_TEAM, 200, kind="event")
        rec.act("approve-adoption", "Reviewer approves PR #3", "POST",
                f"/api/prs/{q(pr3['id'])}/approve", {}, REVIEWER, 200)
        rec.act("merge-adoption", "Merge PR #3", "POST",
                f"/api/prs/{q(pr3['id'])}/merge", {}, REVIEWER, 200)

    recording = {
        "meta": {
            "iceage_version": health.get("version"),
            "recorded_at": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
            "recorded_by": "scripts/record-demo.py",
            "identities": {"": "local-dev (admin, no identity headers)",
                           "data-steward": "approver", "iceage-release-bot": "approver (author of PR #1)",
                           "legacy-team": "engineer"},
            "revert_reason": REVERT_REASON,
            "scrubbed": "API tokens, e-mail addresses and local filesystem paths are replaced",
        },
        "states": rec.states,
        "actions": rec.actions,
        "bodies": rec.bodies,
    }
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(recording, separators=(",", ":"), sort_keys=True))
    size = args.out.stat().st_size
    print(f"wrote {args.out} ({size / 1024:.0f} KiB, {len(rec.states)} states, "
          f"{len(rec.actions)} actions, {len(rec.bodies)} distinct bodies)")


if __name__ == "__main__":
    sys.exit(main())
