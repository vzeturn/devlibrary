# dl-hub-core

Pure, CPU-only decisions of services/agent-hub on the heartbeat path (RT-3566): the rollout bucket and
in-rollout test, the update ramp, the offered percent, the semver bump and the version comparison.
The Worker loads this crate as `wasm32-unknown-unknown` (plain C ABI, no wasm-bindgen); the old TS lives
only as the differential-test oracle in services/agent-hub/test/oracle/.

Build: `services/agent-hub/scripts/build-wasm.sh` (`npm run build:wasm` there).
