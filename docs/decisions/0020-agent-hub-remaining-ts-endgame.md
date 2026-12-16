# 0020: agent-hub remaining TS: endgame

Status: accepted (RT-3590 A1, slice 8). Builds on 0019.

## Context

agent-hub is 9,517 src lines and 8,436 test lines of TS. ADR 0019 already chose the wasm strangler inside one Worker. Slices 1-8 moved the pure decisions (gates, canary health, rollout, install script templates, lanes glue) into crates/dl-hub-core.

## Options

- (a) Keep the TS entry and port route group by route group into dl-hub-core wasm. Each group gets differential goldens and one packed call per route. Afterwards move D1/R2/fetch behind a generic binding trampoline, leaving a TS shim of about 300 lines. The residual is estimated at 2-3.5k TS lines before the trampoline (derived, not measured).
- (b) workers-rs. Needs third-party crates admitted and a spike that measures wasm size and CPU. End state is about 0 TS, and most of the vitest suite is rewritten.
- (c) Move to a Go/Rust host. Rejected: it adds an outage mode, D1/R2 over HTTP, and a change of the fleet's hub URL (RT-0164).

## Decision

(a) now; (b) as the endpoint that removes the last shim, after the spike; (c) rejected.

Slice order: 1 services/lanes.ts (slice 8, this one); 2 the install route decisions (info, download, manifest, prereq selection) with byte-equal responses; 3 the products, bench and deploy routes plus domain/schemas.ts.

## Measured

A wasm call costs 3-10 us plus about 120 us for a 33 KB text (Node, this Mac). Slice 8 adds +3.4 / +20 / +65 us median at 5 / 50 / 200 agents.

## JSON nesting limit

A1 decision (RT-3590 review): keep the depth limits as a deliberate divergence from V8 JSON.parse, which only fails at an engine stack depth. Deeper nesting reads as invalid (400 invalid_json on the routes that answer it). They guard the wasm stack and hostile bodies; legitimate agent payloads nest under 10. Two readers, two limits, both unchanged: `crates/dl-hub-core/src/json.rs` `MAX_DEPTH = 200` (slices 1-9 readers) and `crates/dl-hub-core/src/strict_json.rs` `MAX_DEPTH = 1000` (slice 10 products and deploy-status bodies). Both are pinned at the boundary by unit tests, and the 1000/1001 case by an HTTP test in `services/agent-hub/test/productsRoutesGolden.test.ts`.

## Toolchain

cargo is at ~/.cargo/bin (not on the npm script PATH): `export PATH=$HOME/.cargo/bin:$PATH` before `npm run build:wasm`.
