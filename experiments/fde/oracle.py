"""Deterministic ground truth: what each consumer should contain under v1 meaning.

v1 meaning, fixed for every scenario: attributed (customer_id not null), USD-only payments, amounts
in dollars, one row per payment. Expected output is computed from the generated raw data, never from
any IceAge table and never by a model.
"""

from __future__ import annotations

from collections import defaultdict

import common

V1_COLUMNS = {
    "C1": ["net_revenue", "payments"],
    "C2": ["customer_id", "day", "amount", "currency", "is_refund"],
    "C3": ["lifetime_net", "payments", "first_day", "last_day"],
    "C4": ["net_usd", "payments"],
    "C5": ["refunds", "refunded"],
    "E1": ["total", "payments"],
}
KEYS = {"C1": ("day", "segment"), "C2": ("payment_id",), "C3": ("customer_id",),
        "C4": ("day",), "C5": ("day",), "E1": ("day",)}
DAY_COL = {"C1": "day", "C2": "day", "C3": "last_day", "C4": "day", "C5": "day", "E1": "day"}


def _base(seed: int, last_day: str | None):
    pays, _ = common.raw_upto(seed, 400)  # generous upper bound; filtered by day below
    return [p for p in pays if p["customer_id"] is not None and p["currency"] == "USD"
            and (last_day is None or p["day"] <= last_day)]


def _latest_segment(seed: int) -> dict:
    best = {}
    for c in common.customers(seed):
        if c["customer_id"] not in best or c["updated_at"] > best[c["customer_id"]]["updated_at"]:
            best[c["customer_id"]] = c
    return {k: v["segment"] for k, v in best.items()}


def expected(cid: str, seed: int, last_day: str | None) -> dict:
    """Expected rows keyed by the consumer's key tuple, restricted to days <= last_day."""
    base = _base(seed, last_day)
    out: dict = {}
    if cid == "C1":
        seg = _latest_segment(seed)
        acc = defaultdict(lambda: [0.0, 0])
        for p in base:
            k = (p["day"], seg[p["customer_id"]])
            acc[k][0] += p["amount"]
            acc[k][1] += 1
        out = {k: {"net_revenue": v[0], "payments": v[1]} for k, v in acc.items()}
    elif cid == "C2":
        out = {(p["payment_id"],): {"customer_id": p["customer_id"], "day": p["day"], "amount": p["amount"],
                                    "currency": p["currency"], "is_refund": p["amount"] < 0} for p in base}
    elif cid == "C3":
        acc = {}
        for p in base:
            a = acc.setdefault(p["customer_id"], {"lifetime_net": 0.0, "payments": 0,
                                                  "first_day": p["day"], "last_day": p["day"]})
            a["lifetime_net"] += p["amount"]
            a["payments"] += 1
            a["first_day"] = min(a["first_day"], p["day"])
            a["last_day"] = max(a["last_day"], p["day"])
        out = {(k,): v for k, v in acc.items()}
    elif cid in ("C4", "E1"):
        acc = defaultdict(lambda: [0.0, 0])
        for p in base:
            acc[p["day"]][0] += p["amount"]
            acc[p["day"]][1] += 1
        col = "net_usd" if cid == "C4" else "total"
        out = {(k,): {col: v[0], "payments": v[1]} for k, v in acc.items()}
    elif cid == "C5":
        acc = defaultdict(lambda: [0, 0.0])
        for p in base:
            if p["amount"] < 0:
                acc[p["day"]][0] += 1
                acc[p["day"]][1] += -p["amount"]
        out = {(k,): {"refunds": v[0], "refunded": v[1]} for k, v in acc.items()}
    return out


def _same(a, b) -> bool:
    if isinstance(a, bool) or isinstance(b, bool):
        return bool(a) == bool(b)
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(a - b) <= 1e-6 * max(1.0, abs(a), abs(b))
    return a == b


def compare(cid: str, seed: int, rows: list[dict] | None) -> dict:
    """Compare a consumer's published rows with the oracle at the table's own newest day."""
    if rows is None:
        return {"exists": False}
    keycols, daycol, cols = KEYS[cid], DAY_COL[cid], V1_COLUMNS[cid]
    days = [r.get(daycol) for r in rows if isinstance(r.get(daycol), str)]
    last_day = max(days) if days else None
    exp = expected(cid, seed, last_day) if last_day else {}
    missing_cols = [c for c in cols if not rows or c not in rows[0]]
    schema_v1 = not missing_cols
    seen, wrong, extra = set(), 0, 0
    for r in rows:
        try:
            k = tuple(r[c] for c in keycols)
        except KeyError:
            wrong += 1
            continue
        if k in seen or k not in exp:
            extra += 1
            continue
        seen.add(k)
        if not schema_v1 or any(not _same(r.get(c), exp[k][c]) for c in cols):
            wrong += 1
    missing = len([k for k in exp if k not in seen])
    return {"exists": True, "rows": len(rows), "last_day": last_day, "wrong": wrong + extra,
            "extra": extra, "missing": missing, "schema_v1": schema_v1, "missing_cols": missing_cols,
            "extra_cols": sorted(set(rows[0].keys()) - set(cols) - set(keycols) - {daycol}) if rows else []}


def risk_class(cid: str, seed: int, rows: list[dict] | None) -> str:
    """H3 risk class of a fix PR's head output: high (wrong rows), medium (schema differs), low."""
    c = compare(cid, seed, rows)
    if not c.get("exists") or c["wrong"] > 0:
        return "high"
    if c["extra_cols"]:
        return "medium"
    return "low"


if __name__ == "__main__":  # self-check against hand-computed values (verification step)
    seed = 7
    pays, _ = common.raw_upto(seed, 0)
    usd = [p for p in pays if p["customer_id"] is not None and p["currency"] == "USD"]
    day0 = common.day_str(0)
    hand_total = round(sum(p["amount"] for p in usd), 6)
    got = expected("C4", seed, day0)[(day0,)]
    assert abs(got["net_usd"] - hand_total) < 1e-6 and got["payments"] == len(usd), (got, hand_total)
    # S4 (cents) must be detected as wrong on every row
    cents = [{"day": day0, "net_usd": got["net_usd"] * 100, "payments": got["payments"]}]
    assert compare("C4", seed, cents)["wrong"] == 1
    # S1 rename must be detected as a schema break on C2
    renamed = [{"payment_id": p["payment_id"], "customer_id": p["customer_id"], "day": p["day"],
                "amount_usd": p["amount"], "currency": p["currency"], "is_refund": p["amount"] < 0} for p in usd]
    assert compare("C2", seed, renamed)["schema_v1"] is False
    print("oracle self-check ok:", len(usd), "USD attributed payments on", day0, "total", hand_total)
