# 0021: agent-hub on workers-rs: spike

Status: spike measured; decision below (RT-3590, option (b) of 0020). Measured on p53 (CPU-throttled), 2026-12-18, workers-rs `worker` 0.9.0, worker-build 0.9.0, wrangler 4.171.0, local workerd (`wrangler dev --local`).

## Context

Slices 12-14 of 0019/0020 removed only 30/37/65 TS lines each. services/agent-hub/src still has 8,884 TS lines (routes 1,248; middleware 415; services 3,324; domain 1,025; repo 1,719; index/env 168) and 62 test files with 8,847 lines. The RT acceptance (no non-Rust/Go line in scope) is only reachable through (b). This spike builds the smallest Worker in Rust (`services/agent-hub-rs`, 126 lines of Rust plus 15 generated lines) that calls `dl-hub-core` natively (one additive line in `crates/dl-hub-core/src/lib.rs`: `pub use call::run as call_op`).

Bindings to carry (wrangler.jsonc): D1 `DB`, R2 `ARTIFACTS`, cron `*/15 * * * *`, 13 vars, secrets ADMIN_TOKEN, BENCH_KEY, MCP_TOKEN, CF_DNS_TOKEN, ACME_ACCOUNT_KEY, RT_INGEST_TOKEN, RT_API_TOKEN. The account plan is not stated in wrangler config or docs.

## Measured

| Item | TS worker | Rust worker (spike) |
|---|---|---|
| Release wasm, raw | n/m (the bundle dry-run is denied to subagents) | 604,767 B |
| Release wasm, gzip -9 | n/m | 245,875 B |
| index.js glue (worker-build) | n/m | 24,553 B |
| Build: `worker-build --release` | n/a | 1m08s (cargo 1m02s) after the deps were compiled once; the first cargo check took 2m47s |
| Third-party crates in Cargo.lock | hono, zod (npm) | 81 (worker, wasm-bindgen, serde, url, icu_*, tokio, chrono, ...) |
| target dir | | 321 MB |

Workers size limit: as I recall Cloudflare's published limits (not re-verified in this spike) Free is 3 MB and Paid 10 MB after gzip; 245,875 B gzip is 8.2% of the smaller. Cold start: not obtained (local workerd does not model it).

Byte comparison (same wrangler route host `agent.pms.id.vn`, same persisted D1 with one seeded release; sha256 of the body; status, Content-Type and Cache-Control are equal too):

| Route | sha256 (TS = Rust) | bytes |
|---|---|---|
| /healthz | 4062edaf750fb8074e7e83e0c9028c94e32468a8b6f1614774328ef045150f93 | 11 |
| /install.ps1 | 9b18c3c77123da3c50e733efc0e71262c860a5cfb77300f58578b9fda364caa0 | 76,900 |
| /uninstall.ps1 | a1bbf017c1eb11f22d686227735d53170d33e22e231bd19aadb4d5aba9eb7e57 | 4,616 |
| /install/manifest/dl-agent/stable/2.0.0 (D1 hit) | 6b40a393f123468afe53460d82eb9a4a50ddfe3fa6aa0ea4851576f19004e630 | 40 |
| /install/manifest/dl-agent/stable/9.9.9 (D1 miss, 404) | 477a2b00cea1d0597867ca9be689460d3291d5e1aa2aad83bae2f27b4297d428 | 29 |
| /rt/v1/agents without Access JWT (403) | b90b199d0f781b8b75376099ca2b285d4e6aad1d390182290f0523172ea25b33 | 27 |

Latency: 300 sequential keep-alive requests per cell after one warm-up, client `services/agent-hub-rs/bench`, median / p95 microseconds, second run in brackets (raw lines in `services/agent-hub-rs/bench-results.txt`). Both sides sit behind wrangler's local proxy, so about 4 ms is the floor; this is a parity check, not a CPU benchmark (per-request CPU time was not obtainable locally).

| Route | TS | Rust |
|---|---|---|
| /healthz | 4752 / 6489 (4530 / 6498) | 4948 / 6440 (5314 / 7107) |
| /install.ps1 | 5053 / 6697 (5573 / 7382) | 5098 / 6917 (5762 / 7634) |
| /uninstall.ps1 | 4497 / 6140 (5576 / 19051) | 4531 / 6655 (13888 / 55830, noisy) |
| manifest hit | 5558 / 7439 (7477 / 41171) | 5524 / 7178 (6479 / 8361) |
| manifest miss | 5686 / 8360 (7203 / 21737) | 5551 / 7330 (6717 / 8627) |
| /rt/v1 403 | 6928 / 8877 (8143 / 11525) | 4392 / 6015 (4529 / 6229) |

Reading: no difference above the noise except /rt/v1 (the TS path runs the Access config and logging first). Gotcha: with a `custom_domain` route wrangler serves the TS worker as host `agent.pms.id.vn`; without the same route in the Rust config the origin and the edge gate differ (that cost a 6-byte and a 404 mismatch before it was fixed).

## Findings

- Crate policy: CONTRIBUTING.md forbids third-party crates, even dev-dependencies; the root workspace is `crates/*`. workers-rs brings 81 crates (see `services/agent-hub-rs/Cargo.lock`). There is no deny.toml. The spike lives outside the workspace with its own `[workspace]`. Adopting (b) needs the owner to admit the tree for this one service dir only, pinned (`=0.9.0`, `--locked`).
- Ops are reachable natively only through the one new re-export; every ported op in `dl-hub-core` is unchanged and keeps its Rust tests.
- Install script data still in TS (ROOT_CERTS, prereq pins) was copied into `spike_data.rs` (generated once). A port moves them into `dl-hub-core`.
- The /rt/v1 spike stops at the first gate (header present or not). Access JWT verification, the constant-time compare and the other crypto verbs are not spiked.
- Not spiked: R2, cron (`#[event(scheduled)]`), outbound fetch, streaming proxies (prereq downloads), the /mcp in-process `app.request` self-call (needs a router-level redesign).

## Port estimate (derived from TS line counts; not measured)

| Group | TS lines | Notes |
|---|---|---|
| install routes + services/install | about 84 + glue | easiest, ops exist in Rust |
| products, bench, deploy-page routes | 20 + 13 + 24 plus services | ops exist |
| status page, install report | 127 + 67 | HTML and D1 |
| agent (/v1), signature, repo/agents | 97 + 42 + repo | HMAC in Rust (dl-hash has it), nonce table |
| admin + adminAudit | 340 + 147 | largest D1 surface |
| rt + rtAuth + mcp | 366 + 194 + 110 | Access JWT, constant-time compare |
| repo (D1 SQL) | 1,719 | mechanical, SQL text reused |
| services + domain | 3,324 + 1,025 | pure parts already in dl-hub-core |

Tests: the vitest suite (8,847 lines) goes through Hono `app.request` with fakes, not over HTTP, so it cannot run unchanged against a Rust worker. Reuse path: run it against `wrangler dev` over HTTP (new harness) or carry the differential goldens as sha256 tables like the one above. Reusable share: not measured.

## Recommendation of the spike (not adopted as is, see Decision)

Go for (b) now, conditional on the owner admitting the workers-rs crate tree for `services/agent-hub-rs` only. The spike shows byte parity, a 246 KB gzip wasm and no latency gap on six routes, while the trampoline shim of (a) is a throw-away TS layer the RT acceptance still counts. If the admission is refused, (a) with the trampoline is the only path and the 0 TS end state is not reachable.

Slice plan with a route-table strangler: the Rust worker owns `agent.pms.id.vn`; unported routes go to the existing TS worker through a service binding. Order: install, healthz, uninstall; products, bench and deploy-page; agent /v1; install report and status page; admin; rt and mcp; cron and R2. A slice is one route-table entry; reverting it removes the entry (the TS worker still serves it). Releases stay reversible because the TS worker stays published until the last entry moves, then is retired.

## Risks

- Crate admission and supply chain (81 crates, two `syn` versions); wasm-bindgen must match worker-build exactly.
- Disk: the spike target is 321 MB (this machine had 8.5 GB free).
- The service-binding hop adds a request per forwarded call; not measured.
- CPU per request on real Workers is not measured; a canary on the real platform is needed before the first production slice.
- Unmeasured: TS bundle size, cold start, R2, cron and fetch in Rust.

## Decision (RT-3590 A1, 2026-12-18)

Status: accepted for the next slices; the crate admission stays open.

- Not admitting the workers-rs tree now: it contradicts CONTRIBUTING.md ("No third-party crates") and the measured gain so far is parity, not speed. `services/agent-hub-rs` stays on the spike branch (draft PR), not on main.
- Continue 0020 (a), but port the IO-bound code (repo SQL, services) into `dl-hub-core` against host-IO traits (D1 query, R2, fetch, clock, random) instead of packed per-route calls. The TS side shrinks to a generic trampoline that implements those host calls. This work is the same under (a) and (b): under (b) only the trait implementation changes.
- Revisit the admission when the TS left is the trampoline shim alone. The question then is concrete: admit workers-rs for that shim, or accept a generated glue file. Until then the RT acceptance "no non-Rust/Go line in scope" is not reachable and the RT stays open.

## Addendum (slice 15): host-IO for D1

The wasm is synchronous and D1 is async, so an IO-bound op is a resumable step function in `dl-hub-core/src/host_io.rs` (wasm op `io`): args `name, n, arg1..argn, result1..`. It answers `D\n<response>` (done) or `N\n<json [{m:first|all|run, s:sql, p:[params]}]>` (statements to run; more than one run as `db.batch`). The generic trampoline `runIo` (`src/wasm/hubCore.ts`) runs them on `env.DB`, appends one result text per statement (`first` = row JSON or `null`, `all` = rows JSON, `run` = empty) and calls again until `D`. Ops are deterministic and replay from step one, so wasm keeps no state between calls. A new op is Rust only. First port: `repo/rtAdopted.ts` (smallest repo module, 10 lines, 2 queries); differential golden in `test/hubCoreCall.test.ts` asserts identical SQL, binds and query count against the old TS.

Measured per step (wasm `call('io', ...)`, no D1 time, 40 samples of 2000 calls, Node): median 8.3 us, p95 92.6 us.
