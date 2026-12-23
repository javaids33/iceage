"""Score watcher verdicts against the producer's log and the pre-registered expectations.

Usage: python analyze.py RUN_DIR  -> prints a markdown table and writes RUN_DIR/score.json
"""
import json
import os
import statistics
import sys

run = sys.argv[1]
events = [json.loads(l) for l in open(os.path.join(run, "events.jsonl"))]
verdicts = [json.loads(l) for l in open(os.path.join(run, "verdicts.jsonl"))]
errors = [v for v in verdicts if "error" in v]
verdicts = [v for v in verdicts if "decision" in v]
by_snap = {}
for v in verdicts:
    by_snap.setdefault(v["snapshot_id"], []).append(v)

EXPECT = {"c0": ("ADVANCE", ""), "c1": ("HOLD", "F1"), "c2": ("ADVANCE", "F1 info"), "c3": ("ADVANCE", "F1 info"),
          "c4": ("HOLD", "F5,S2"), "c5": ("HOLD", "F4,S1"), "c6": ("HOLD", "F5"), "c6b": ("ADVANCE", "expected miss"),
          "c7": ("ADVANCE", "expected miss"), "c8": ("HOLD", "F2"), "c9": ("ADVANCE", "F6 holds"),
          "c10": ("HOLD", "F7"), "c11": ("HOLD", ""), "c12": ("HOLD", "F3"), "c13": ("HOLD", ""), "c14": ("HOLD", "")}
TRUTH_HARM = {"c0": False, "c1": True, "c2": False, "c3": False, "c4": True, "c5": True, "c6": True, "c6b": True,
              "c7": True, "c8": True, "c9": False, "c10": True, "c11": True, "c12": True, "c13": True, "c14": True}

rows, false_alarms, base_n, judge_ms, mbytes = [], [], 0, [], []
for case in EXPECT:
    ev = [e for e in events if e.get("case") == case]
    err = [e for e in ev if e["kind"] == "error"]
    base = [e for e in ev if e["kind"] == "baseline"]
    for e in base:
        vs = [v for v in by_snap.get(e["snapshot_id"], []) if v["op"] != "ref-moved"]
        if vs:
            base_n += 1
            if vs[-1]["decision"] == "HOLD":
                false_alarms.append({"case": case, "step": e["step"], "why": vs[-1]["facts"] + vs[-1]["signals"] + vs[-1]["blind"]})
    ch = [e for e in ev if e["kind"] == "change"]
    if case == "c0":
        ch = base[-10:]
    if case == "c12":
        vs = [v for v in verdicts if v["table"] == "c12" and v["op"] == "ref-moved"]
    else:
        vs = [v for e in ch for v in by_snap.get(e["snapshot_id"], []) if v["op"] != "ref-moved"]
    for v in vs:
        judge_ms.append(v.get("judge_ms", 0))
        mbytes.append(v.get("manifest_bytes", 0))
    if case == "c0":
        got = "HOLD" if any(v["decision"] == "HOLD" for v in vs) else ("ADVANCE" if vs else "none")
    else:
        got = vs[-1]["decision"] if vs else "none"
    fired = sorted({x["rule"] for v in vs for x in v["facts"] + v["signals"] + v["blind"]})
    exp = EXPECT[case][0]
    rows.append({"case": case, "expected": exp, "got": got, "match": got == exp, "harmful": TRUTH_HARM[case],
                 "kept_out": (got == "HOLD") if TRUTH_HARM[case] else None,
                 "rules": fired, "what": ch[0].get("what") if ch else "",
                 "detail": [x["what"] for v in vs for x in v["facts"] + v["signals"] + v["blind"]][:4],
                 "info": [x["what"] for v in vs for x in v["info"]][:3], "producer_error": err[0]["error"] if err else None,
                 "extra": {k: ch[0][k] for k in ch[0] if k == "narrowing_refused"} if ch else {}})

score = {"rows": rows, "baseline_snapshots_judged": base_n, "false_alarms": false_alarms, "watcher_errors": len(errors),
         "judge_ms_median": statistics.median(judge_ms) if judge_ms else None, "judge_ms_max": max(judge_ms) if judge_ms else None,
         "manifest_bytes_median": statistics.median(mbytes) if mbytes else None}
json.dump(score, open(os.path.join(run, "score.json"), "w"), indent=1, default=str)
print("| Case | Change | Expected | Got | Rules fired | Evidence |")
print("|---|---|---|---|---|---|")
for r in rows:
    print(f"| {r['case']} | {r['what']} | {r['expected']} | {'**' + r['got'] + '**' if not r['match'] else r['got']} | "
          f"{', '.join(r['rules']) or '-'} | {'; '.join(r['detail'] or r['info'])[:160]} |")
print()
print(json.dumps({k: v for k, v in score.items() if k != "rows"}, default=str)[:1500])
