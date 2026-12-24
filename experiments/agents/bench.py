"""Replay IceAge's captured coordination input to several local models and score the answers.

The input is exactly what IceAge sent (system prompt = the coordinate-downstream skill, user
message = canaries, SQL and the upstream PR), with IceAge's Ollama options (context size, output
limit, thinking off). Scoring needs no judgement:

- json:     the reply parses into the skill's JSON object (same extraction IceAge uses).
- impact:   each table's rating against the canary's floor (the least impact the canary shows).
            "under" means below the floor; IceAge would raise it, so it costs nothing but shows
            the model misread the evidence.
- fix:      each proposed fix is run in Sail on the upstream PR's snapshot and must return the
            same columns and rows (money rounded to cents) as the table's original SQL on the
            snapshot before the change. Anything else is a wrong fix.

usage: python -I bench.py <capture.json> <scenario-label> <reps> <model@host> [...]
       host: main (127.0.0.1:11434) or f (127.0.0.1:11436, models stored on F:)
"""
import json
import re
import sys
import time
import urllib.request
from decimal import Decimal
from pathlib import Path

from pyspark.sql import SparkSession

HOSTS = {"main": "http://127.0.0.1:11434", "f": "http://127.0.0.1:11436"}
ORDER = {"none": 0, "unclear": 1, "changes_values": 2, "breaks": 3}
HERE = Path(__file__).resolve().parent


def call(host, body, timeout=1800):
    req = urllib.request.Request(HOSTS[host] + "/api/chat", json.dumps(body).encode(),
                                 {"content-type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.load(r)


def extract_json(text):
    text = re.sub(r"<think>.*?</think>", "", text, flags=re.S)
    a, b = text.find("{"), text.rfind("}")
    if a < 0 or b <= a:
        return None
    try:
        return json.loads(text[a:b + 1])
    except ValueError:
        return None


def table_sql(sql, alias_tables, snap_for):
    def sub(m):
        alias = m.group(1)
        t = f"lake.{alias_tables[alias]}"
        s = snap_for.get(alias)
        return f"{t} VERSION AS OF {s}" if s else t
    return re.sub(r"\{\{\s*(\w+)\s*\}\}", sub, sql)


def norm(v):
    if isinstance(v, (float, Decimal)):
        return round(float(v), 2) + 0.0  # -0.0 -> 0.0
    return v


def rows(spark, sql, order=None):
    """Columns and sorted rows; money rounded to cents. With `order`, columns are taken by name in
    that order (IceAge writes a result into the table's columns by name)."""
    df = spark.sql(sql)
    cols = df.columns
    if order is not None:
        if sorted(c.lower() for c in cols) != sorted(c.lower() for c in order):
            return cols, None
        idx = {c.lower(): i for i, c in enumerate(cols)}
        pick = [idx[c.lower()] for c in order]
        cols = list(order)
    else:
        pick = list(range(len(cols)))
    out = [tuple(norm(r[i]) for i in pick) for r in df.collect()]
    return cols, sorted(out, key=repr)


def score_fix(spark, fix, d, alias_tables, truth):
    """(ok, reason, sample) for one proposed fix, judged as IceAge and the data would."""
    up = d["reads_upstream_as"].strip("{} ")
    if "{{" + up + "}}" not in fix.replace(" ", ""):
        return False, "refused by IceAge: does not read {{%s}}" % up, None
    head = d["canary"]["pins_used"][up]
    try:
        cols, got = rows(spark, table_sql(fix, alias_tables, {up: head}), order=truth[0])
    except Exception as e:  # noqa: BLE001
        return False, f"does not run: {str(e).splitlines()[0][:160]}", None
    if got is None:
        return False, "columns differ", {"got": cols, "want": truth[0]}
    if got != truth[1]:
        diff = [(g, w) for g, w in zip(got, truth[1]) if g != w][:1]
        return False, ("row count differs" if len(got) != len(truth[1]) else "values differ"), \
            {"got": repr(diff[0][0]) if diff else None, "want": repr(diff[0][1]) if diff else None}
    return True, None, None


def setup(cap_path):
    cap = json.load(open(cap_path))
    user = json.loads(cap["request"]["messages"][1]["content"])
    prefix = user["dependents"][0]["fqn"].split("_")[0]
    alias_tables = {"payments": f"{prefix}_stage.payments_clean", "customers": f"{prefix}_raw.customers"}
    deps = {d["fqn"]: d for d in user["dependents"]}
    spark = SparkSession.builder.remote("sc://127.0.0.1:15051").getOrCreate()
    truth = {}
    for fqn, d in deps.items():
        up = d["reads_upstream_as"].strip("{} ")
        truth[fqn] = rows(spark, table_sql(d["sql"], alias_tables, {up: d["canary"]["control_pins_used"][up]}))
    return cap, deps, alias_tables, spark, truth


def rescore(cap_path, results_path):
    _, deps, alias_tables, spark, truth = setup(cap_path)
    runs = json.loads(Path(results_path).read_text())
    for r in runs:
        for p in r["per_table"]:
            if p.get("fix_sql"):
                p["fix_ok"], p["fix_err"], p["sample"] = score_fix(spark, p["fix_sql"], deps[p["fqn"]],
                                                                   alias_tables, truth[p["fqn"]])
    Path(results_path).write_text(json.dumps(runs, indent=2))
    print("rescored", len(runs), "runs")


def main():
    if sys.argv[1] == "--rescore":
        return rescore(sys.argv[2], sys.argv[3])
    cap = json.load(open(sys.argv[1]))
    label, reps = sys.argv[2], int(sys.argv[3])
    models = sys.argv[4:]
    req = cap["request"]
    user = json.loads(req["messages"][1]["content"])
    prefix = user["dependents"][0]["fqn"].split("_")[0]  # e.g. s4bnr7
    alias_tables = {"payments": f"{prefix}_stage.payments_clean", "customers": f"{prefix}_raw.customers"}
    deps = {d["fqn"]: d for d in user["dependents"]}

    spark = SparkSession.builder.remote("sc://127.0.0.1:15051").getOrCreate()
    truth = {}
    for fqn, d in deps.items():
        up = d["reads_upstream_as"].strip("{} ")
        before = d["canary"]["control_pins_used"][up]
        truth[fqn] = rows(spark, table_sql(d["sql"], alias_tables, {up: before}))

    results = []
    for spec in models:
        model, host = spec.split("@")
        for rep in range(reps):
            body = dict(req, model=model, keep_alive="5m")
            t0 = time.time()
            try:
                reply = call(host, body)
                err = None
            except Exception as e:  # noqa: BLE001 - recorded, not hidden
                reply, err = {}, f"{type(e).__name__}: {e}"
            secs = round(time.time() - t0, 1)
            text = (reply.get("message") or {}).get("content", "")
            parsed = extract_json(text) if text else None
            items = {i.get("fqn"): i for i in (parsed or {}).get("dependents", []) if isinstance(i, dict)}
            per = []
            for fqn, d in deps.items():
                floor = d["least_impact_the_canary_shows"]
                it = items.get(fqn, {})
                imp = it.get("impact")
                fix = it.get("fix_sql") or None
                fix_ok, fix_err, sample = None, None, None
                if fix:
                    fix_ok, fix_err, sample = score_fix(spark, fix, d, alias_tables, truth[fqn])
                per.append({"fqn": fqn, "floor": floor, "impact": imp, "fix_sql": fix, "sample": sample,
                            "exact": imp == floor,
                            "under": imp in ORDER and ORDER[imp] < ORDER[floor],
                            "missing": imp not in ORDER,
                            "fix": bool(fix), "fix_ok": fix_ok, "fix_err": fix_err})
            res = {"scenario": label, "model": model, "host": host, "rep": rep + 1, "seconds": secs,
                   "error": err, "done_reason": reply.get("done_reason"),
                   "prompt_tokens": reply.get("prompt_eval_count"), "output_tokens": reply.get("eval_count"),
                   "load_seconds": round((reply.get("load_duration") or 0) / 1e9, 1),
                   "json_ok": parsed is not None, "per_table": per, "reply": text}
            results.append(res)
            n = len(per)
            print(f"{label} {model:<20} rep{rep + 1} {secs:>6}s json={res['json_ok']!s:<5} "
                  f"exact={sum(p['exact'] for p in per)}/{n} under={sum(p['under'] for p in per)} "
                  f"fixes={sum(p['fix'] for p in per)} ok={sum(1 for p in per if p['fix_ok'])} "
                  f"wrong={sum(1 for p in per if p['fix_ok'] is False)} out_tok={res['output_tokens']} {err or ''}",
                  flush=True)
        # Free the GPU for the next model.
        try:
            call(host, {"model": model, "messages": [], "keep_alive": 0}, timeout=60)
        except Exception:  # noqa: BLE001
            pass
    out = HERE / "results" / f"results_{label}.json"
    prev = json.loads(out.read_text()) if out.exists() else []
    out.write_text(json.dumps(prev + results, indent=2))


if __name__ == "__main__":
    main()
