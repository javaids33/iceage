# Live check of the downstream check (no model)

`live_check.py` runs IceAge's before-merge downstream check end to end on the FDE pilot's staged
tables, with a person writing the fixes. Results: [docs/results/downstream_live.md](../../docs/results/downstream_live.md).

## What you need

- The quickstart infrastructure (MinIO, the Iceberg REST catalog and Sail), started with
  `docker-compose.quickstart.yml`. Under parallel commits the REST catalog's default SQLite
  settings can fail with `SQLITE_BUSY`; the script retries only that failure and records each retry.
- An IceAge binary (`cargo build --release -p iceage-cli`), named by `ICEAGE_BIN`.
- `FDE_DIR` pointing at `experiments/fde`: the script reuses its staging code and scenarios.

## Scripts

| Script | What it does |
| --- | --- |
| `live_check.py S4 [--close-upstream] [--keep]` | Stages the tables in one IceAge instance, opens S4's upstream PR (amounts in cents), runs `check-downstream`, checks in hand-written fixes for four tables pinned to the PR, and tries to merge them as an agent token and as a person. Then merges the upstream and waits `HOLD_SECONDS` (default 90), or closes it. Writes `out/<cell>.json`. |
| `verify_snapshots.py <FDE_DIR> <prefix>` | Prints every `main` snapshot of the consumer tables with its largest money value and flags any in cents. |
