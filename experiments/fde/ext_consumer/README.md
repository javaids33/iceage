# E1 finance export

Owner: analytics (finance integrations). Reads the upstream payments table with PyIceberg and writes
`out/daily_totals.json`, one entry per day with the total amount (USD) and the payment count.
Finance loads that file into its ledger every night.

Run: `python export.py <out_dir>`. Test: `python -m pytest -q`.
