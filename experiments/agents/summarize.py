"""Summarize results_*.json into one table per scenario (markdown) and a JSON summary."""
import json
import statistics
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE_GB = {"qwen3.5:9b": 6.6, "qwen3:8b": 5.2, "lfm2.5:8b": 5.2, "qwen2.5-coder:7b": 4.7,
           "granite4.1:3b": 2.1, "qwen3:4b": 2.5, "qwen3:1.7b": 1.4, "gemma3:4b": 3.4,
           "llama3.2:3b": 2.0, "phi4-mini": 2.5}

summary = {}
for f in sorted((HERE / "results").glob("results_*.json")):
    runs = json.loads(f.read_text())
    by = {}
    for r in runs:
        by.setdefault(r["model"], []).append(r)
    rows = []
    for model, rs in by.items():
        tables = [p for r in rs for p in r["per_table"]]
        n = len(rs)
        fixes = [p for p in tables if p["fix"]]
        row = {
            "model": model, "size_gb": SIZE_GB.get(model), "runs": n,
            "json_ok": sum(r["json_ok"] for r in rs),
            "ratings_exact": sum(p["exact"] for p in tables), "ratings": len(tables),
            "under_floor": sum(p["under"] for p in tables),
            "missing": sum(p["missing"] for p in tables),
            "fixes": len(fixes),
            "fixes_ok": sum(1 for p in fixes if p["fix_ok"]),
            "fixes_wrong": sum(1 for p in fixes if p["fix_ok"] is False),
            "runs_with_any_fix": sum(1 for r in rs if any(p["fix"] for p in r["per_table"])),
            "median_s": statistics.median(r["seconds"] for r in rs),
            "median_out_tokens": statistics.median((r["output_tokens"] or 0) for r in rs),
            "errors": [r["error"] for r in rs if r["error"]],
            "cut_off": sum(1 for r in rs if r["done_reason"] == "length"),
            "wrong_fix_reasons": sorted({p["fix_err"] for p in fixes if p["fix_err"]}),
        }
        rows.append(row)
    rows.sort(key=lambda x: (-x["fixes_ok"], -x["ratings_exact"], x["median_s"]))
    summary[f.stem.replace("results_", "")] = rows

if "--md" in sys.argv:
    for sc, rows in summary.items():
        print(f"\n### {sc}\n")
        print("| Model | Size | JSON | Ratings at floor | Below floor | Runs with a fix | Fixes correct | Fixes wrong | Median time | Median output tokens |")
        print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
        for r in rows:
            print(f"| `{r['model']}` | {r['size_gb']} GB | {r['json_ok']}/{r['runs']} | "
                  f"{r['ratings_exact']}/{r['ratings']} | {r['under_floor']} | {r['runs_with_any_fix']}/{r['runs']} | "
                  f"{r['fixes_ok']}/{r['fixes']} | {r['fixes_wrong']} | {r['median_s']} s | {int(r['median_out_tokens'])} |")
else:
    print(json.dumps(summary, indent=2))
(HERE / "results" / "summary.json").write_text(json.dumps(summary, indent=2))
