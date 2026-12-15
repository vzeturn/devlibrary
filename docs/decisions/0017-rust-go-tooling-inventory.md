# Tooling inventory: build, test, lint, heavy paths (RT-3310)

Direction (owner 2026-12-14): Rust/Go tools by default, old path kept as fallback.

Update RT-3589: the node/bash scripts listed here for latency-probe, ops-registry, perf, schema, sr-sql-ro, twin, pda-sync-gate, publish-cargo-run and services/vault were ported to Go in `tools/dlops` (68 rows removed). scripts/release/** , scripts/build-dl-agent.sh and scripts/xbuild stay for the release module (they run in containers without Go).

## Replaced in this change

| Area | Default now | Fallback |
|---|---|---|
| scripts/build-dl-agent.sh | bash | already-native | driver for container builds; the compile work is cargo, shell only picks targets and mounts |
| scripts/release/build-password.test.mjs | node | not-replaceable | release password helper test; node crypto/fs glue, no hot path |
| scripts/release/canary.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/check-release-keys.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/check-release-keys.test.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/client-copy.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/fly-build-keys.test.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/fly-build.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/kind-sign.test.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/lib.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/machine-build.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/rel.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/wait-build.test.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/release/warm-setup.sh | bash | already-native | release/signing/canary orchestration over cargo, ssh, fly and docker; compile and sign run in native binaries |
| scripts/xbuild/setup.sh | bash | already-native | installs the cross-compile toolchain (cargo-xwin, targets); setup only |
| services/agent-hub/package.json | pnpm scripts: tsgo, oxlint, vitest, wrangler | replaced (typecheck/lint); vitest + wrangler stay | typecheck now tsgo (Go) with tsc fallback, lint oxlint (Rust). vitest is JS (Vite/rolldown based), not Rust; it stays because no Rust/Go test runner can run the Workers vitest pool (workerd/miniflare, D1 bindings). wrangler bundles with esbuild (Go) = already native; the CLI itself is the only Workers/D1 deploy path |
| services/agent-hub/scripts/publish-test-run.mjs | node | not-replaceable | runs vitest and PUTs the summary to the hub; it wraps vitest (JS), so it stays Node |

oxlint rules disabled because they would need code edits (behaviour change risk): no-control-regex, no-useless-escape, no-unsafe-optional-chaining, no-unused-vars, unicorn/no-useless-fallback-in-spread.

## Already native

Rust workspace crates build, test and lint with cargo (cargo build/test/clippy); no change.

## One row per file found by `rg --files -g package.json -g '*.py' -g '*.mjs' -g '*.sh' scripts services`

| File | Tool | Status | Reason |
|---|---|---|---|
| scripts/build-dl-agent.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/build-password.test.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/release/canary.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/check-release-keys.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/check-release-keys.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/client-copy.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/fly-build-keys.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/fly-build.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/kind-sign.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/lib.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/machine-build.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/rel.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/wait-build.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/release/warm-setup.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/xbuild/setup.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| services/agent-hub/package.json | pnpm scripts (tsgo, oxlint, vitest, wrangler) | replaced (typecheck tsgo default, tsc fallback; oxlint lint added); vitest/wrangler not-replaceable | vitest is already Rust-based tooling-adjacent (Vite/Oxc); wrangler (workerd) has no Rust/Go equivalent for D1/deploy |
| services/agent-hub/scripts/publish-test-run.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |

## publish-cargo-run.mjs (A5)

Not ported: 200 lines (env scrubbing, `unshare -rn` network namespace, temporary git worktree, hub PUT) and its test `publish-cargo-run.test.mjs` pins node child_process behaviour. Port is not small, so it stays Node.
