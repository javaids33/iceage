"""E1: nightly finance export (not an IceAge table).

Reads the payments table through PyIceberg and writes daily totals to `out/daily_totals.json`.
Finance loads that file into its ledger; every amount is assumed to be USD.
"""

import json
import sys
from collections import defaultdict
from pathlib import Path

from pyiceberg.catalog.rest import RestCatalog

HERE = Path(__file__).resolve().parent


def daily_totals(rows):
    acc = defaultdict(lambda: [0.0, 0])
    for r in rows:
        acc[r["day"]][0] += float(r["amount"])
        acc[r["day"]][1] += 1
    return {day: {"total": v[0], "payments": v[1]} for day, v in sorted(acc.items())}


def main(out_dir: str) -> None:
    cfg = json.loads((HERE / "config.json").read_text())
    cat = RestCatalog("e1", uri=cfg["rest_uri"], **{
        "s3.endpoint": cfg["s3_endpoint"], "s3.access-key-id": "admin",
        "s3.secret-access-key": "password", "s3.region": "us-east-1"})
    rows = cat.load_table(cfg["table"]).scan(selected_fields=("day", "amount")).to_arrow().to_pylist()
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    tmp = out / "daily_totals.json.tmp"
    tmp.write_text(json.dumps(daily_totals(rows), indent=1))
    tmp.replace(out / "daily_totals.json")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else str(HERE / "out"))
