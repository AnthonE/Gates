#!/usr/bin/env bash
# The demo's page into plugins/target/web. Serve that folder over http.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown -p demo
t=${CARGO_TARGET_DIR:-target}
rm -rf "$t/web" && mkdir -p "$t/web"
wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$t/web" --out-name demo "$t/wasm32-unknown-unknown/release/demo.wasm"
cp -r demo/web/. demo/assets "$t/web/"
ls -l "$t/web"
