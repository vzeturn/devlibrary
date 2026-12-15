# dl-hub-core

Pure, CPU-only decisions of services/agent-hub on the heartbeat path (RT-3566): the rollout bucket and
in-rollout test, the update ramp, the offered percent, the semver bump and the version comparison; since RT-3590 also the edge gate (`edge.rs`) the PowerShell installer templates (`scripts/`) and the bench script's data block (`benchdata.rs`).
The Worker loads this crate as `wasm32-unknown-unknown` (one C-ABI entry point `dl_call` over length-framed
text, no wasm-bindgen); the old TS behaviour is pinned by services/agent-hub/test/fixtures/hub-core-golden.json.

Build: `npm run build:wasm` in services/agent-hub.
