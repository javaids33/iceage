# Live runs of the built-in agents

These scripts run IceAge's experimental coordinator agent ([docs/AGENTS.md](../../docs/AGENTS.md))
against a local model, on the FDE pilot's staged tables. They also replay the exact input IceAge
sent to several smaller models, to see which ones can do the job. Results and every attempt,
including the failed ones, are in [docs/results/agents_live.md](../../docs/results/agents_live.md).

## What you need

- The quickstart infrastructure (MinIO, the Iceberg REST catalog and Sail), started with
  `docker-compose.quickstart.yml`. Under parallel commits the REST catalog's default SQLite
  settings failed with `SQLITE_BUSY`; `catalog-busy.override.yml` sets a busy timeout, rollback
  journal mode and one connection. Add it with a second `-f`.
- An IceAge binary (`cargo build --release -p iceage-cli`), named by `ICEAGE_BIN`.
- `FDE_DIR` pointing at `experiments/fde`. The live run reuses its staging code and scenarios.
- Ollama with the model to test. Nothing leaves the machine.

## Scripts

| Script | What it does |
| --- | --- |
| `live_run.py <S1\|S4> [--model M] [--keep]` | Stages the pilot's tables in one IceAge instance, opens the scenario's upstream PR, asks the coordinator to check downstream, and goes through fix PRs, approvals and merges as a person would. Waits `HOLD_SECONDS` (default 90) after the upstream merge, so scheduled rebuilds get a chance to run. Writes `out/<cell>.json`. |
| `verify_snapshots.py <FDE_DIR> <prefix>` | Prints every `main` snapshot of the consumer tables with its time, row count and largest money value, to see whether wrong data was ever published. |
| `record_proxy.py <dir> <port>` | Sits between IceAge and Ollama and saves each `/api/chat` request and reply. Point `AGENT_BASE_URL` at it to capture an input. |
| `bench.py <capture> <label> <reps> <model@host> ...` | Replays a captured input to each model with IceAge's own options and scores the answer without judgement: valid JSON, ratings against the canary's floor, and each proposed fix run in Sail against the original SQL. |
| `summarize.py [--md]` | One row per model and scenario from `results/results_*.json`. Writes `results/summary.json`. |

`captures/` holds the two inputs IceAge sent in the live runs (S4: amounts in cents; S1: a
renamed column). They contain only the pilot's synthetic data.
