# 0020: agent-hub remaining TS: what stays, what moves

Status: accepted (RT-3590 slice 8). Builds on 0019.

## Context

Slices 1-7 moved the pure decision logic (gates, canary health, rollout, install scripts, templates) into crates/dl-hub-core. The Worker still holds route glue, D1/KV access, fetch calls and the cron entries.

## Decision

- Rust owns decisions; TS owns I/O. Each service keeps only reads and writes (D1, KV, fetch, logging) and calls one packed op per evaluation (`callPacked`, field count prefix, `\x1f` separated; a field holding `\x1f` falls back to the framed form).
- services/lanes.ts (slice 8): offer (ops `offer`), rollout percent (`rollout`), canary watch with selftest parsing and sticky auto-rollback (`watch`) are in crates/dl-hub-core/src/lanes.rs. TS keeps the repo reads, the pause write and the warn log.
- Every port starts from goldens captured from the old TS (test/golden/*.json, under 150 KB) and must replay with 0 mismatches.
- Remaining TS (routes, hono glue, D1/KV, fetch, acme/dns providers) stays until workers-rs is admitted (0019 Revisit). No further decision logic is left to port beyond heartbeatSeconds and laneConfig, which are config reads only.

## Toolchain

cargo lives in ~/.cargo/bin (not on the npm script PATH): `export PATH=$HOME/.cargo/bin:$PATH` before `npm run build:wasm`. Slices 3-7 built with it. wasm32-unknown-unknown with the min-size profile.

## Consequences

wasm grows per slice (313 KB after slice 8). Ratchet (0018) guards TS growth.
