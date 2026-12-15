# RT-3590: agent-hub to Rust, strangler by route group

Parent: RT-3566 (M3). ADR: docs/decisions/0019-agent-hub-rust-strangler.md. Ratchet: ADR 0018.

## Inventory (services/agent-hub/src, 12,133 lines)

Entry `src/index.ts` (76 lines): Hono app, host gate middleware (fallback host serves /v1, /install, /healthz only), GET /healthz, GET /install.ps1, GET /uninstall.ps1, route mounts, `scheduled()`.

Mounts: /install (installReport, install), /products, /v1 (agent), /admin, /bench, /deploy, /rt/v1, /mcp.

Cron: one, `*/15 * * * *` (index.ts scheduled(), L60): prunes nonces and the install-report rate table, reconciles edge certs.

Durable Objects: none. Queues: none. KV: none.

Bindings: D1 `DB`, R2 `ARTIFACTS`; vars HEARTBEAT_SECONDS, CANARY_HEARTBEAT_SECONDS, GATE_*, MINOR_RAMP, SITE_CANARY_*, HUB_URLS, ACCESS_TEAM_DOMAIN, MCP_ACCESS_*; secrets ADMIN_TOKEN, BENCH_KEY, MCP_TOKEN, RT_API_TOKEN, RT_INGEST_TOKEN, CF_DNS_TOKEN, ACME_ACCOUNT_KEY (and RT_ACCESS_AUD, RT_INGEST_URL, RT_INSTALL_PROJECT, CF_DNS_ZONE_ID, ACME_DIRECTORY).

| File | Lines | Routes | Routes (first, with line) | Env |
|---|---|---|---|---|
| src/routes/admin.ts | 338 | 53 | GET / (L106); GET /tenants (L108); PUT /tenants/:id (L109); POST /enroll-codes (L116); GET /enroll-codes (L122); DELETE /enroll-codes/:id (L123); ... | ACCESS_AUD, ACCESS_TEAM_DOMAIN, ADMIN_TOKEN, ARTIFACTS, BENCH_KEY, CANARY_HEARTBEAT_SECONDS, DB, GATE_MIN_AGENTS, GATE_SOAK_HOURS, GATE_SOAK_HOURS_MAJOR, GATE_SOAK_HOURS_MINOR, GATE_SOAK_HOURS_PATCH, MINOR_RAMP, SITE_CANARY_HOURS, SITE_CANARY_SILENT_SECONDS |
| src/routes/agent.ts | 98 | 10 | POST /enroll (L19); POST /heartbeat (L35); POST /attach (L42); POST /reports (L47); POST /agent/selftest (L53); POST /agent/schema-snapshot (L61); ... | ACME_ACCOUNT_KEY, ACME_DIRECTORY, ARTIFACTS, CANARY_HEARTBEAT_SECONDS, CF_DNS_TOKEN, CF_DNS_ZONE_ID, DB, GATE_MIN_AGENTS, GATE_SOAK_HOURS, GATE_SOAK_HOURS_MAJOR, GATE_SOAK_HOURS_MINOR, GATE_SOAK_HOURS_PATCH, HEARTBEAT_SECONDS, HUB_URLS, MINOR_RAMP |
| src/routes/bench.ts | 17 | 1 | GET /:token (L10) | BENCH_KEY, DB |
| src/routes/deploy.ts | 32 | 2 | GET / (L18); POST /status (L28) | DB, HEARTBEAT_SECONDS, HUB_URLS |
| src/routes/install.ts | 101 | 6 | GET /info/:product/:channel/:target (L25); GET /download/:product/:channel/:version/:target (L33); GET /manifest/:product/:channel/:version (L47); GET /prereq/dotnet48.exe (L58); GET /prereq/sp1-x64.exe (L70); GET /legacy.ps1 (L82) | ARTIFACTS, DB, HUB_URLS |
| src/routes/installReport.ts | 68 | 1 | POST /report (L21) | DB, RT_INGEST_TOKEN, RT_INGEST_URL, RT_INSTALL_PROJECT |
| src/routes/mcp.ts | 111 | 2 | GET / (L60); POST / (L62) | ACCESS_AUD, ACCESS_TEAM_DOMAIN, DB, MCP_ACCESS_AUD, MCP_ACCESS_REQUIRED, MCP_TOKEN |
| src/routes/products.ts | 32 | 1 | POST /:product/enroll-codes (L25) | DB |
| src/routes/rt.ts | 437 | 9 | POST /bundles (L153); GET /bundles/:id (L177); POST /agents/:id/attach (L203); POST /agents/:id/adopt (L210); POST /agents/:id/commands (L218); GET /agents (L276); ... | ACCESS_AUD, ACCESS_TEAM_DOMAIN, ADMIN_TOKEN, DB, MCP_TOKEN, RT_ACCESS_AUD, RT_API_TOKEN |
| src/routes/statusPage.ts | 128 | 0 | renderer for admin GET / | CANARY_HEARTBEAT_SECONDS, DB, GATE_*, MINOR_RAMP |

Other big files: install/script.ts 639, install/benchScript.ts 556, install/legacyScript.ts 461, services/mcpTools.ts 429, rtAuth.ts 215.

## Strangler shape

One deployable Worker. The TS Hono app stays the entry. Per request it first calls the Rust wasm (`dl_call`, op `edge`): Rust answers `status\nbody` (host gate 404, `/healthz` 200) or `""` to continue into the TS routes. The TS gate and `/healthz` are deleted, Rust is the only implementation. Slices move behind the same call, one route group per PR, each with a differential or golden test under services/agent-hub/test.

Workers-rs/worker-build is not used yet: the toolchain and third-party crates are not available here (see ADR). When the whole Worker moves (ADR 0018 E4) the wasm glue and the TS entry go away.

## Port order

1. Edge preamble: host gate + /healthz (slice 1, done, crates/dl-hub-core/src/edge.rs; the TS copy is deleted).
2. Heartbeat and update-offer (agent.ts POST /heartbeat, GET update offer; ADR 0018 step 1a; compare/bump/ramp/offered ops already in Rust).
3. products.ts, deploy.ts, bench.ts (small, read mostly).
4. install scripts (slice 2, done: script.ts, benchScript.ts, legacyScript.ts, benchLegacy.ts templates now in crates/dl-hub-core/src/scripts), then install.ts and installReport.ts routes.
5. agent.ts rest (enroll, attach, reports, selftest).
6. admin.ts + statusPage.ts (largest, D1 heavy).
7. rt.ts and mcp.ts (auth with Access JWT; dl-jwt).
8. scheduled() cron last, with D1/ACME.

## Parallel slices (disjoint files)

- A: products.ts + deploy.ts + bench.ts (+ own tests).
- B: install.ts + installReport.ts + install/*.ts.
- C: rt.ts + rtAuth.ts + mcp.ts + services/mcpTools.ts.
- D: admin.ts + statusPage.ts.
Each needs its own new module in crates/dl-hub-core (e.g. products.rs); the shared files call.rs (op constant), hubCore.ts (OPS order) and index.ts must be touched serially, so land them in order or rebase on the op list.

## Slice 1 status

Edge preamble ported and the TS duplicate deleted. Differential test test/edgeRust.test.ts: 9 HUB_URLS lists x 11 hosts x 17 paths x 3 methods (GET, POST, HEAD) against a frozen copy of the old TS: 0 mismatches. Deliberate deviation: exotic HUB_URLS config entries (IPv6 host, short IPv4, percent escapes, non-ASCII host) are invalid in Rust; the old TS accepted some of them, they are not valid hub origins.

## Slice 2 status

The four PowerShell installer templates (install 560, legacy 431, bench 468, bench legacy 252 lines) live as raw strings in crates/dl-hub-core/src/scripts; op `script` takes the template name and marker/value pairs and substitutes in the caller's order. The TS functions keep their signatures and pass the blocks TS still owns (prereq, service, demo, root certs, arrival SQL, the bench data block). Golden test: test/installGolden.test.ts (16 installScript/legacyInstallScript/legacyScript digests) and test/benchGolden.test.ts (16 bench payloads), digests captured from the old TS before it was deleted: byte-identical.
