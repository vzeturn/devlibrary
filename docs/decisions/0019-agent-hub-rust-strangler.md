# 0019: agent-hub moves to Rust as a strangler inside one Worker

Status: accepted (RT-3590, part of RT-3566 M3). Builds on 0018.

## Context

agent-hub is a Hono Worker (about 12k lines of TS). The repo has no third-party crates and this machine has no worker-build, wasm-pack or rustup, so workers-rs is not buildable today. crates/dl-hub-core already compiles to wasm32 (cdylib, `dl_call` over length-framed text) and is loaded by src/wasm/hubCore.ts.

## Decision

- One deployable Worker. TS stays the entry and calls Rust first; Rust answers `status\nbody` or `""` (defer to TS). Route groups move one per PR, each with a differential test (TS oracle vs Rust) that must show 0 mismatches.
- First slice: fallback-host gate and GET /healthz (op `edge`, crates/dl-hub-core/src/edge.rs). Rust takes only plain URLs and defers anything the WHATWG parser might normalise differently.
- HUB_URLS parsing now lives only in Rust (op `hubUrls`). Entries with IPv6 hosts, short IPv4 (e.g. `127.1`), percent-escapes or IDN hosts are dropped by design: the WHATWG normalisation of these is not reimplemented. The production value (two plain https hostnames, wrangler.jsonc) parses identically to the old TS (pinned in test/hubCoreCall.test.ts).
- The op order in call.rs and OPS in hubCore.ts must stay equal.

## Revisit

Move to workers-rs (worker-build) when third-party crates are admitted and the toolchain exists; then the TS entry and wasm glue are removed (0018 E4). Port order and parallel slices are in docs/plans/rt-3590-agent-hub-rust.md.

## Consequences

wasm grows per slice (about 103 KB now); the ratchet (0018) is the guard on TS growth.
