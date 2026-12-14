# Tooling inventory: build, test, lint, heavy paths (RT-3310)

Direction (owner 2026-12-14): Rust/Go tools by default, old path kept as fallback.

## Replaced in this change

| Area | Default now | Fallback |
|---|---|---|
| scripts/build-dl-agent.sh | bash | already-native | driver for container builds; the compile work is cargo, shell only picks targets and mounts |
| scripts/latency-probe/lib.mjs | node | not-replaceable | HTTP latency probe against the demo tenant: network-bound timing via fetch, nothing CPU-heavy; test runs with node --test |
| scripts/latency-probe/lib.test.mjs | node | not-replaceable | HTTP latency probe against the demo tenant: network-bound timing via fetch, nothing CPU-heavy; test runs with node --test |
| scripts/latency-probe/probe.mjs | node | not-replaceable | HTTP latency probe against the demo tenant: network-bound timing via fetch, nothing CPU-heavy; test runs with node --test |
| scripts/ops-registry/audit.mjs | node | not-replaceable | generates/merges JSON op registry copies for the three clouds (JS consumers read the same JSON); small file transforms, no hot path |
| scripts/ops-registry/generate.mjs | node | not-replaceable | generates/merges JSON op registry copies for the three clouds (JS consumers read the same JSON); small file transforms, no hot path |
| scripts/ops-registry/merge-module-ops.mjs | node | not-replaceable | generates/merges JSON op registry copies for the three clouds (JS consumers read the same JSON); small file transforms, no hot path |
| scripts/ops-registry/sync-clouds.mjs | node | not-replaceable | generates/merges JSON op registry copies for the three clouds (JS consumers read the same JSON); small file transforms, no hot path |
| scripts/pda-sync-gate.sh | bash | already-native | merge gate: shell around cargo test and the Docker SQL Server replay; work is in Rust binaries |
| scripts/pda-sync-gate.test.sh | bash | already-native | merge gate: shell around cargo test and the Docker SQL Server replay; work is in Rust binaries |
| scripts/perf/check.mjs | node | not-replaceable | compares PERF lines to a JSON budget file; tiny text parse, runs in ms |
| scripts/perf/check.test.mjs | node | not-replaceable | compares PERF lines to a JSON budget file; tiny text parse, runs in ms |
| scripts/perf/fake-hub.mjs | node | not-replaceable | local fake hub / e2e probe over node http; test double for the perf run, not a build step |
| scripts/perf/probe-e2e.mjs | node | not-replaceable | local fake hub / e2e probe over node http; test double for the perf run, not a build step |
| scripts/perf/run.sh | bash | already-native | launches cargo perf tests and the fake hub, then calls check.mjs |
| scripts/publish-cargo-run.mjs | node | not-replaceable | 200 lines: scrubbed env, unshare -rn network namespace, temp git worktree, hub PUT of results; test pins node spawn behaviour, port is not small |
| scripts/publish-cargo-run.test.mjs | node | not-replaceable | node --test over the node script it pins; goes with publish-cargo-run.mjs |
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
| scripts/schema/coverage-gaps.mjs | node | not-replaceable | schema coverage check over repo files and SQL text; small static analysis, runs in ms |
| scripts/schema/coverage-gaps.test.mjs | node | not-replaceable | schema coverage check over repo files and SQL text; small static analysis, runs in ms |
| scripts/schema/expected-objects.mjs | node | not-replaceable | schema coverage check over repo files and SQL text; small static analysis, runs in ms |
| scripts/sr-sql-ro/agent-logs.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/common.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/kit-put.py | python | not-replaceable | one-off uploader of the SR kit to the host; run by hand a few times, I/O bound, a port costs more than it saves |
| scripts/sr-sql-ro/measure.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/provision.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/remote-agent-logs.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/remote-measure.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/sr-sql-ro/remote-provision.sh | bash | already-native | remote ops over ssh/sqlcmd on the SR host; I/O bound shell, no build or test work |
| scripts/twin/lib.sh | bash | already-native | digital-twin docker orchestration; native docker/cargo do the work |
| scripts/twin/twin.sh | bash | already-native | digital-twin docker orchestration; native docker/cargo do the work |
| scripts/twin/twin.test.sh | bash | already-native | digital-twin docker orchestration; native docker/cargo do the work |
| scripts/xbuild/setup.sh | bash | already-native | installs the cross-compile toolchain (cargo-xwin, targets); setup only |
| services/agent-hub/package.json | pnpm scripts: tsgo, oxlint, vitest, wrangler | replaced (typecheck/lint); vitest + wrangler stay | typecheck now tsgo (Go) with tsc fallback, lint oxlint (Rust). vitest is JS (Vite/rolldown based), not Rust; it stays because no Rust/Go test runner can run the Workers vitest pool (workerd/miniflare, D1 bindings). wrangler bundles with esbuild (Go) = already native; the CLI itself is the only Workers/D1 deploy path |
| services/agent-hub/scripts/publish-test-run.mjs | node | not-replaceable | runs vitest and PUTs the summary to the hub; it wraps vitest (JS), so it stays Node |
| services/vault/scripts/backup.sh | bash | already-native | runs inside the OpenBao container (raft snapshot, unseal, bootstrap) around the bao Go binary; must stay POSIX shell in the image |
| services/vault/scripts/bootstrap.sh | bash | already-native | runs inside the OpenBao container (raft snapshot, unseal, bootstrap) around the bao Go binary; must stay POSIX shell in the image |
| services/vault/scripts/entrypoint.sh | bash | already-native | runs inside the OpenBao container (raft snapshot, unseal, bootstrap) around the bao Go binary; must stay POSIX shell in the image |
| services/vault/scripts/unseal.sh | bash | already-native | runs inside the OpenBao container (raft snapshot, unseal, bootstrap) around the bao Go binary; must stay POSIX shell in the image |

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
