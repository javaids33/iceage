"""Feeder: every 60 s append the next day of raw payments, then run E1 from its repo's HEAD."""

import json
import subprocess
import sys
import time

import common
import stage
from common import Cell

INTERVAL = 60


def run_e1(cell: Cell) -> dict:
    repo = cell.state()["ext_repo"]
    out = cell.dir / "e1_out"
    head = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=repo, capture_output=True, text=True).stdout.strip()
    p = subprocess.run([sys.executable, "export.py", str(out)], cwd=repo, capture_output=True, text=True, timeout=120)
    return {"e1_exit": p.returncode, "e1_head": head, "e1_err": p.stderr.strip().splitlines()[-1:] if p.returncode else []}


def main(cell_id: str) -> None:
    cell = Cell.load(cell_id)
    day = cell.state()["last_day"]
    log = open(cell.dir / "feed.jsonl", "a")
    while True:
        t0 = time.time()
        day += 1
        rec = {"t": common.now_iso(), "day_index": day, "day": common.day_str(day)}
        try:
            stage.append_day(cell, day)
            rec["appended"] = True
        except Exception as e:  # recorded, never hidden
            rec["append_error"] = str(e)[:300]
        try:
            rec.update(run_e1(cell))
        except Exception as e:
            rec["e1_exit"], rec["e1_err"] = -1, [str(e)[:300]]
        st = cell.state()
        st["last_day"] = day
        (cell.dir / "state.json").write_text(json.dumps(st, indent=1))
        log.write(json.dumps(rec) + "\n")
        log.flush()
        time.sleep(max(1.0, INTERVAL - (time.time() - t0)))


if __name__ == "__main__":
    main(sys.argv[1])
