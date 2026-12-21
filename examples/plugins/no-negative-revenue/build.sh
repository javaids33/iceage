#!/usr/bin/env bash
# Build the module and place it where the manifest's entrypoint points.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --target wasm32-wasip1
cp "${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release/no-negative-revenue.wasm" plugin.wasm
echo "built plugin.wasm ($(wc -c < plugin.wasm) bytes)"
