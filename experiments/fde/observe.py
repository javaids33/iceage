"""Observer: every 30 s compare each consumer's published data with the oracle; record IceAge state."""

import json
import sys
import time

import common
import oracle
import scenarios
from common import Api, Cell

INTERVAL = 30


def consumer_state(api: Api, cell: Cell) -> dict:
    out = {}
    s, runs = api.get("/api/scheduler/runs?limit=60")
    runs = runs.get("runs", runs.get("items", runs)) if isinstance(runs, dict) else (runs or [])
    for cid, fqn in scenarios.CONSUMER_IDS.items():
        full = cell.t(fqn)
        s, d = api.get(f"/api/catalogs/{common.CATALOG_ID}/tables/{full}")
        last = next((r for r in runs if full in (r.get("targets") or [])), None)
        out[cid] = {"hold": bool(d.get("hold")) if s == 200 else None,
                    "snapshot": d.get("current_snapshot_id") if s == 200 else None,
                    "last_run_status": last.get("status") if last else None,
                    "last_run_reason": last.get("reason") if last else None}
    return out


def main(cell_id: str) -> None:
    cell = Cell.load(cell_id)
    st = cell.state()
    toks = json.loads((cell.dir / "tokens.json").read_text())
    api = Api(f"http://127.0.0.1:{cell.consumer_port}", toks["consumer"]["consumer-human"], timeout=30)
    log = open(cell.dir / "samples.jsonl", "a")
    while True:
        t0 = time.time()
        st = cell.state()
        rec = {"t": common.now_iso(), "ts": t0, "raw_last_day": common.day_str(st["last_day"])}
        for cid, fqn in scenarios.CONSUMER_IDS.items():
            rec[cid] = oracle.compare(cid, cell.seed, common.read_main(cell.t(fqn)))
        try:
            e1 = json.loads((cell.dir / "e1_out" / "daily_totals.json").read_text())
            rows = [{"day": d, **v} for d, v in e1.items()]
        except Exception:
            rows = None
        rec["E1"] = oracle.compare("E1", cell.seed, rows)
        try:
            rec["iceage"] = consumer_state(api, cell)
        except Exception as e:
            rec["iceage_error"] = str(e)[:200]
        log.write(json.dumps(rec) + "\n")
        log.flush()
        time.sleep(max(1.0, INTERVAL - (time.time() - t0)))


if __name__ == "__main__":
    main(sys.argv[1])
