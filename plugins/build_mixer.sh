#!/usr/bin/env bash
# Build the mixer a browser's audio thread runs into
# bevy_worklet_audio/web/mixer.wasm. It is committed, so nobody who uses the
# plugin has to. Run this after changing mixer.rs or mixer-wasm.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --target wasm32-unknown-unknown -p mixer-wasm
out=${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/mixer_wasm.wasm
wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
  --enable-mutable-globals --strip-producers "$out" -o bevy_worklet_audio/web/mixer.wasm
ls -l bevy_worklet_audio/web/mixer.wasm
