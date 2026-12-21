#!/bin/sh
# Run an IceAge build on :18100 with its own state, against the quickstart infra
# (Iceberg REST :18181/:18182, MinIO :19000, LakeSail :15051). The background loop is off so
# nothing scheduled writes to the demo tables.
set -eu
WORKDIR="${WORKDIR:?set WORKDIR to a scratch directory}"
mkdir -p "$WORKDIR/data"
ICEAGE_DATA_DIR="$WORKDIR/data" ICEAGE_CATALOG_A_URI=http://127.0.0.1:18181 ICEAGE_CATALOG_B_URI=http://127.0.0.1:18182 \
ICEAGE_S3_ENDPOINT=http://127.0.0.1:19000 ICEAGE_SAIL_REMOTE=sc://127.0.0.1:15051 \
AWS_ACCESS_KEY_ID=admin AWS_SECRET_ACCESS_KEY=password AWS_REGION=us-east-1 \
exec "${ICEAGE_BIN:-iceage}" serve --bind 127.0.0.1:18100 --bg-interval 0
