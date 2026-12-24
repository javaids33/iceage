"""Drive one experiment cell. Every action is appended to events.jsonl / decisions.jsonl.

  python cell.py up S1 A2 [--seed 7] [--slot 0]
  python cell.py open-upstream <cell> [--step 0]
  python cell.py merge-upstream <cell> [--step 0]
  python cell.py human <cell> producer|consumer approve|merge|close|update-branch <pr> [--reason ...]
  python cell.py show <cell>
  python cell.py agent-log <cell> <role> <tokens> <duration_ms> <tool_uses>
  python cell.py prompt <cell> fde|consumer-de|healer|prbot [pr ...]
  python cell.py down <cell>
  python cell.py metrics <cell>
"""

from __future__ import annotations

import argparse
import json
import time

import common
import scenarios
import stage
from common import Api, Cell


def event(cell: Cell, kind: str, **kw) -> dict:
    rec = {"t": common.now_iso(), "ts": time.time(), "kind": kind, **kw}
    with open(cell.dir / "events.jsonl", "a") as f:
        f.write(json.dumps(rec) + "\n")
    return rec


def apis(cell: Cell):
    toks = json.loads((cell.dir / "tokens.json").read_text())
    p = f"http://127.0.0.1:{cell.producer_port}"
    c = f"http://127.0.0.1:{cell.consumer_port}"
    return {
        "producer-eng": Api(p, toks["producer"]["producer-eng"]),
        "producer-human": Api(p, toks["producer"]["producer-human"]),
        "consumer-human": Api(c, toks["consumer"]["consumer-human"]),
    }


def cmd_up(a):
    cell = Cell(a.scenario.upper(), a.arm.upper(), a.seed, a.slot)
    st = stage.up(cell)
    event(cell, "up", ports=[cell.producer_port, cell.consumer_port])
    print(json.dumps({"cell": cell.id, "sandboxes": st["sandboxes"], "ext_repo": st["ext_repo"]}, indent=1))


def cmd_open(a):
    cell = Cell.load(a.cell)
    step = scenarios.scenario(cell.scenario)["steps"][a.step]
    api = apis(cell)["producer-eng"]
    b = stage.prefixed_bundle(cell, step)
    r = stage.checkin(api, cell, "stage.payments_clean", b)
    pr = stage.wait_pr(api, r["pr_number"])
    ev = event(cell, "upstream_open", step=a.step, pr=r["pr_number"], status=pr["status"],
               head=pr.get("head_snapshots"))
    print(json.dumps(ev))


def cmd_merge(a):
    cell = Cell.load(a.cell)
    api = apis(cell)["producer-human"]
    opened = [json.loads(l) for l in open(cell.dir / "events.jsonl") if '"upstream_open"' in l]
    scripted = [e for e in opened if e["step"] == a.step][-1]["pr"]
    pr = int(a.pr) if a.pr else scripted  # --pr: the FDE's alternative upstream PR
    s0, cur = api.get(f"/api/prs/{pr}")
    if isinstance(cur, dict) and cur.get("status") == "OUT_OF_DATE":
        su, _ = api.post(f"/api/prs/{pr}/update-branch")
        decision(cell, "producer", "update-branch", pr, "OUT_OF_DATE before merge", {"http": su})
        stage.wait_pr(api, pr)
    s1, o1 = api.post(f"/api/prs/{pr}/approve")
    s2, o2 = api.post(f"/api/prs/{pr}/merge")
    ev = event(cell, "upstream_merge", step=a.step, pr=pr, scripted_pr=scripted, alternative=pr != scripted,
               approve=s1, merge=s2,
               status=(o2 or {}).get("status") if isinstance(o2, dict) else None,
               error=(o2 or {}).get("error") if isinstance(o2, dict) else str(o2)[:200])
    decision(cell, "producer", "approve+merge", pr, a.reason or "upstream merge per arm rule")
    print(json.dumps(ev))


def decision(cell: Cell, org: str, action: str, pr, reason: str, result=None):
    rec = {"t": common.now_iso(), "ts": time.time(), "org": org, "action": action, "pr": pr,
           "reason": reason, "result": result}
    with open(cell.dir / "decisions.jsonl", "a") as f:
        f.write(json.dumps(rec) + "\n")


def cmd_human(a):
    cell = Cell.load(a.cell)
    api = apis(cell)[f"{a.org}-human"]
    path = {"approve": "approve", "merge": "merge", "close": "close", "update-branch": "update-branch"}[a.action]
    body = {"reason": a.reason, "reject": True} if a.action == "close" else None
    s, out = api.post(f"/api/prs/{a.pr}/{path}", body)
    res = {"http": s, "status": out.get("status") if isinstance(out, dict) else None,
           "error": out.get("error") if isinstance(out, dict) else None}
    decision(cell, a.org, a.action, a.pr, a.reason or "", res)
    print(json.dumps(res))


def cmd_show(a):
    cell = Cell.load(a.cell)
    ap = apis(cell)
    for org, api in (("producer", ap["producer-human"]), ("consumer", ap["consumer-human"])):
        s, prs = api.get("/api/prs?limit=50")
        prs = prs.get("items", prs) if isinstance(prs, dict) else prs
        print(f"== {org} PRs")
        for p in prs or []:
            appr = p.get("approvals_detail") or p.get("approvals")
            print(f"  #{p['number']} {p['status']:<16} {p['author']:<20} {p['targets']} {p['title'][:60]} approvals={appr}")
        s, al = api.get("/api/alerts?limit=50")
        al = al.get("items", al) if isinstance(al, dict) else al
        print(f"== {org} open alerts")
        for x in al or []:
            if x.get("status") == "OPEN" and x.get("category") != "unsigned_write":
                print(f"  {x['id'][:8]} {x['category']:<16} {x.get('asset_fqn')} {x['title'][:80]}")


def cmd_agent_log(a):
    cell = Cell.load(a.cell)
    with open(cell.dir / "agents.jsonl", "a") as f:
        f.write(json.dumps({"t": common.now_iso(), "role": a.role, "tokens": a.tokens,
                            "duration_ms": a.duration_ms, "tool_uses": a.tool_uses}) + "\n")


PROMPT_ROLES = {"fde": "fde", "consumer-de": "consumer_de", "healer": "healer", "prbot": "prbot"}


def cmd_prompt(a):
    """Print a role card with this cell's values filled in. Refuses if a placeholder is left."""
    import re
    cell = Cell.load(a.cell)
    text = (common.HERE / "agents" / f"{PROMPT_ROLES[a.role]}.md").read_text()
    opened = [json.loads(l) for l in open(cell.dir / "events.jsonl") if '"upstream_open"' in l]
    values = {
        "upstream_pr": str(opened[-1]["pr"]) if opened else "?",
        "upstream_table": cell.t("stage.payments_clean"),
        "consumer_tables": "`, `".join(cell.t(f) for f in scenarios.CONSUMERS),  # cards wrap it in backticks
        "sandbox": str(cell.dir / "sandboxes" / a.role),
        "consumer_e1_anchor": cell.t("app.e1_export"),
        "pr_list": ", ".join(f"#{p}" for p in a.prs) if a.prs else "every open PR",
    }
    for k, v in values.items():
        text = text.replace("{" + k + "}", v)
    left = sorted(set(re.findall(r"\{([a-z_]+)\}", text)) - {"fqn", "id", "n", "consumer_fqn"})
    if left:
        raise SystemExit(f"unfilled placeholders in {a.role}: {left}")
    if "?" == values["upstream_pr"] and "{upstream_pr}" in (common.HERE / "agents" / f"{PROMPT_ROLES[a.role]}.md").read_text():
        raise SystemExit("no upstream PR opened in this cell yet")
    if cell.arm == "A3":
        import contracts
        text += "\n" + contracts.AGENT_NOTE
    event(cell, "prompt", role=a.role, prs=a.prs)
    print(text)


def cmd_down(a):
    cell = Cell.load(a.cell)
    stage.down(cell)
    event(cell, "down")


def cmd_metrics(a):
    import metrics
    print(json.dumps(metrics.compute(Cell.load(a.cell)), indent=1))


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("up"); p.add_argument("scenario"); p.add_argument("arm")
    p.add_argument("--seed", type=int, default=7); p.add_argument("--slot", type=int, default=0); p.set_defaults(f=cmd_up)
    for name, f in (("open-upstream", cmd_open), ("merge-upstream", cmd_merge)):
        p = sub.add_parser(name); p.add_argument("cell"); p.add_argument("--step", type=int, default=0); p.set_defaults(f=f)
        if name == "merge-upstream":
            p.add_argument("--pr", default=None); p.add_argument("--reason", default="")
    p = sub.add_parser("human"); p.add_argument("cell"); p.add_argument("org", choices=["producer", "consumer"])
    p.add_argument("action", choices=["approve", "merge", "close", "update-branch"]); p.add_argument("pr")
    p.add_argument("--reason", default=""); p.set_defaults(f=cmd_human)
    p = sub.add_parser("show"); p.add_argument("cell"); p.set_defaults(f=cmd_show)
    p = sub.add_parser("agent-log"); p.add_argument("cell"); p.add_argument("role")
    p.add_argument("tokens", type=int); p.add_argument("duration_ms", type=int); p.add_argument("tool_uses", type=int)
    p.set_defaults(f=cmd_agent_log)
    p = sub.add_parser("prompt"); p.add_argument("cell"); p.add_argument("role", choices=list(PROMPT_ROLES))
    p.add_argument("prs", nargs="*"); p.set_defaults(f=cmd_prompt)
    for name, f in (("down", cmd_down), ("metrics", cmd_metrics)):
        p = sub.add_parser(name); p.add_argument("cell"); p.set_defaults(f=f)
    a = ap.parse_args()
    a.f(a)


if __name__ == "__main__":
    main()
