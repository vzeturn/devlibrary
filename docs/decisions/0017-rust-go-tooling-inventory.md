# Tooling inventory: build, test, lint, heavy paths (RT-3310)

Direction (owner 2026-12-14): Rust/Go tools by default, old path kept as fallback.

## Replaced in this change

| Area | Default now | Fallback |
|---|---|---|
| services/agent-hub typecheck | `npm run typecheck` = tsgo (@typescript/native-preview, Go) | `npm run typecheck:tsc` (tsc 5.9.3) |
| services/agent-hub lint | `npm run lint` = oxlint (Rust), config `.oxlintrc.json`, category correctness | none (new) |

oxlint rules disabled because they would need code edits (behaviour change risk): no-control-regex, no-useless-escape, no-unsafe-optional-chaining, no-unused-vars, unicorn/no-useless-fallback-in-spread.

## Already native

Rust workspace crates build, test and lint with cargo (cargo build/test/clippy); no change.

## One row per file found by `rg --files -g package.json -g '*.py' -g '*.mjs' -g '*.sh' scripts services`

| File | Tool | Status | Reason |
|---|---|---|---|
| scripts/build-dl-agent.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/latency-probe/lib.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/latency-probe/lib.test.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/latency-probe/probe.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/ops-registry/audit.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/ops-registry/generate.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/ops-registry/merge-module-ops.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/ops-registry/sync-clouds.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/pda-sync-gate.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/pda-sync-gate.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/perf/check.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/perf/check.test.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/perf/fake-hub.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/perf/probe-e2e.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/perf/run.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/publish-cargo-run.mjs | node | not-replaceable (this pass) | 200 lines: env scrubbing, unshare -rn isolation, git worktree, hub PUT; test pins node spawn behaviour; port is not small |
| scripts/publish-cargo-run.test.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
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
| scripts/schema/coverage-gaps.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/schema/coverage-gaps.test.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/schema/expected-objects.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| scripts/sr-sql-ro/agent-logs.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/common.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/kit-put.py | python | not-replaceable (this pass) | small kit uploader; ~no hot path, port yields no benefit |
| scripts/sr-sql-ro/measure.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/provision.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/remote-agent-logs.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/remote-measure.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/sr-sql-ro/remote-provision.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/twin/lib.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/twin/twin.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/twin/twin.test.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| scripts/xbuild/setup.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| services/agent-hub/package.json | pnpm scripts (tsgo, oxlint, vitest, wrangler) | replaced (typecheck tsgo default, tsc fallback; oxlint lint added); vitest/wrangler not-replaceable | vitest is already Rust-based tooling-adjacent (Vite/Oxc); wrangler (workerd) has no Rust/Go equivalent for D1/deploy |
| services/agent-hub/scripts/publish-test-run.mjs | node (.mjs) | not-replaceable (this pass) | glue/test scripts over fetch/fs/child_process, run by node --test; no compute hot path |
| services/vault/scripts/backup.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| services/vault/scripts/bootstrap.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| services/vault/scripts/entrypoint.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |
| services/vault/scripts/unseal.sh | bash | already-native (orchestrates cargo/docker/ssh) | thin shell orchestration over cargo/docker/ssh; the work runs in Rust/native binaries |

## publish-cargo-run.mjs (A5)

Not ported: 200 lines (env scrubbing, `unshare -rn` network namespace, temporary git worktree, hub PUT) and its test `publish-cargo-run.test.mjs` pins node child_process behaviour. Port is not small, so it stays Node.
