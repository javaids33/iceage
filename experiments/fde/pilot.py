"""Pilot driver: the mechanical steps of a cell, so the human only makes the checklist decisions.

  python pilot.py upstream-now <cell>          A0/A1: open the upstream PR and merge it once checks pass.
                                               S7: then wait 5 minutes and do the same for step 1.
  python pilot.py wait-notice <cell> <secs>    A2: wait for the first upstream_change notice after the
                                               latest upstream PR opened.
  python pilot.py wait-alert <cell> <secs>     A1: wait for the first consumer alert (any category but
                                               unsigned_write) raised after the latest upstream merge.

Every action goes through cell.py, so events.jsonl and decisions.jsonl stay the record.
"""

from __future__ import annotations

import datetime as dt
import json
import subprocess
import sys
import time

import scenarios
from common import HERE, Cell
from cell import apis

PASSED = ("AWAITING_REVIEW", "READY")


def run(*args: str) -> str:
    out = subprocess.run([sys.executable, str(HERE / "cell.py"), *args], capture_output=True, text=True)
    sys.stdout.write(out.stdout)
    sys.stderr.write(out.stderr)
    return out.stdout


def events(cell: Cell, kind: str) -> list[dict]:
    p = cell.dir / "events.jsonl"
    return [e for e in (json.loads(l) for l in open(p)) if e["kind"] == kind] if p.exists() else []


def ts(iso: str) -> float:
    return dt.datetime.fromisoformat(iso.replace("Z", "+00:00")).timestamp()


def upstream_now(cell_id: str) -> None:
    cell = Cell.load(cell_id)
    steps = scenarios.scenario(cell.scenario)["steps"]
    for step in range(len(steps)):
        if step:
            time.sleep(300)
        opened = json.loads(run("open-upstream", cell_id, "--step", str(step)).strip().splitlines()[-1])
        if opened.get("status") not in PASSED:
            print(json.dumps({"cell": cell_id, "step": step, "not_merged": opened.get("status")}))
            return
        # The feed can move main between building and merging (409). merge-upstream runs
        # update-branch when the PR is OUT_OF_DATE, so a retry is enough.
        for attempt in range(4):
            reason = "A0/A1 rule: checks passed" + (f" (retry {attempt} after 409)" if attempt else "")
            run("merge-upstream", cell_id, "--step", str(step), "--reason", reason)
            merges = [e for e in events(cell, "upstream_merge") if e.get("step") == step]
            if merges and merges[-1].get("status") == "MERGED":
                break
            time.sleep(5)


def alerts(cell: Cell) -> list[dict]:
    s, a = apis(cell)["consumer-human"].get("/api/alerts?limit=200")
    a = a.get("items", a) if isinstance(a, dict) else a
    return [x for x in (a or []) if x.get("category") != "unsigned_write"]


def wait(cell_id: str, secs: int, notice: bool) -> None:
    cell = Cell.load(cell_id)
    t0 = time.time()
    while time.time() - t0 < secs:
        if notice:
            since = (events(cell, "upstream_open") or [{"ts": 0}])[-1]["ts"]
            hits = [x for x in alerts(cell) if x.get("category") == "upstream_change"
                    and ts(x["created_at"]) >= since - 1]
        else:
            merges = [e for e in events(cell, "upstream_merge") if e.get("status") == "MERGED"]
            since = merges[-1]["ts"] if merges else None
            hits = [x for x in alerts(cell) if since and ts(x["created_at"]) >= since - 1]
        if hits:
            first = min(hits, key=lambda x: x["created_at"])
            print(json.dumps({"cell": cell_id, "first": first["created_at"], "category": first["category"],
                              "asset": first.get("asset_fqn"), "count": len(hits)}))
            return
        time.sleep(5)
    print(json.dumps({"cell": cell_id, "none_within_s": secs}))


def main() -> None:
    cmd, cell_id = sys.argv[1], sys.argv[2]
    if cmd == "upstream-now":
        upstream_now(cell_id)
    elif cmd in ("wait-notice", "wait-alert"):
        wait(cell_id, int(sys.argv[3]), cmd == "wait-notice")
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
