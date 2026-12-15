#!/usr/bin/env bash
# Builds crates/dl-hub-core to src/wasm/dl_hub_core.wasm (RT-3566). Needs rustup target wasm32-unknown-unknown.
# The .wasm is committed so the Worker bundles without a Rust toolchain; rerun this after any change
# to the crate (test/hubCoreWasm.test.ts compares the committed build with the TS oracle).
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
cd "$root"
cargo build -p dl-hub-core --target wasm32-unknown-unknown --profile min-size --locked
mkdir -p "$here/src/wasm"
cp target/wasm32-unknown-unknown/min-size/dl_hub_core.wasm "$here/src/wasm/dl_hub_core.wasm"
ls -l "$here/src/wasm/dl_hub_core.wasm"
