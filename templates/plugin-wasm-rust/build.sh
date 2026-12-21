#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
rustup target add wasm32-wasip1 >/dev/null
cargo build --release --target wasm32-wasip1
cp "${CARGO_TARGET_DIR:-target}"/wasm32-wasip1/release/*.wasm plugin.wasm
