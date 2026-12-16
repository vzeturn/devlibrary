# Rust/Go strangler roadmap to 100% (RT-3566, parent RT-3554)

Status: accepted (owner goal 2026-12-15: Rust/Go 100/100; new backend and tooling code only in Rust or Go). Extends 0017 (tooling inventory, which ported the first scripts and left publish-cargo-run.mjs on Node); does not repeat it.

## Metric

Rust+Go share = (Rust + Go code lines) / (all programming-language code lines), from `scc` code lines (no comments, no blanks), excluding `vendor,node_modules,dist,target,.git,generated`.
Counted languages: Rust, Go, TypeScript, JavaScript, C#, Python, Shell, PowerShell, Batch, Java, C, C++, Ruby, PHP, Kotlin. Not counted (data, docs, config): Markdown, JSON, SQL, TOML, YAML, HCL, CSV, plain text, MSBuild, Dockerfile, C headers.
Tool: `go run -C tools/langratchet . measure` (JSON; `-by-dir` adds the per-directory split of non-Rust/Go code). Baseline: `docs/metrics/rust-go.json`.
Target: 100% of the counted set after the exceptions below are excluded from the denominator (exceptions are listed, not hidden: the raw number stays published as `pct`).

## Baseline (main a351d63, 2026-12-15)

| Language | Code lines |
|---|---|
| Rust | 419,654 |
| Go | 517 (the ratchet tool itself) |
| TypeScript | 17,638 |
| C# | 3,751 |
| Python | 1,681 |
| Shell | 1,573 |
| JavaScript | 959 |
| PowerShell | 522 |
| Total counted | 446,295 |

Rust+Go = 94.15% (the 2026-12-15 brief figure, main 164fcb6, was 94.14%: Rust 419,119 + Go 206 of 445,442).

Non-Rust/Go code by directory (lines):

| Area | Lines | Languages | Disposition |
|---|---|---|---|
| services/agent-hub | 17,702 | TS 17,622 (of it about 7,400 tests), JS 80 | Step 1 |
| tools/oracle-flexgrid, scripts/pda-sync (RT-3588: crates/ holds none) | about 470 (C# 230 ActiveX stand-in, Shell 261, PS 17 oracle drivers) | C#, Shell, PS | Exception E1 |
| scripts/ (release, twin, sr-sql-ro, perf, latency-probe, ops-registry, schema, xbuild, top level) | about 2,030 | Shell 1,141, JS 865, PS 168, Py 30 | Steps 2 to 4 (E3 for guest PS) |
| bindings/dotnet | 237 | C# 219, PS 18 | Exception E2 |
| deploy/migrate (Migrate-Iis.ps1) | 321 | PowerShell | Exception E3 |
| services/vault/scripts | 130 | Shell | Step 3 |

## Exceptions (excluded from the 100% target; each needs this ADR to change)

- E1 (narrowed by RT-3588) Reference oracle harness outside crates/: tools/oracle-flexgrid (C# ActiveX stand-in for the POS WIN oracle machine) and scripts/pda-sync/oracle-*.sh (VM drivers). Vector generators (C#/Python/JS/TS/sh under crates/*/testdata) were deleted: their outputs are committed golden fixtures; the generators stay in git history (see docs/oracle-generators.md). The C# sources the pda-sync tests diff against are frozen text snapshots (testdata/cs/**/*.cs.txt).
- E2 bindings/dotnet: the .NET SDK binding must be C# (consumers P/Invoke from .NET); thin layer over dl-ffi.
- E3 Windows-side PowerShell (deploy/migrate/Migrate-Iis.ps1, scripts/twin/guest/guest.ps1, scripts/release/client-copy/verify.ps1, bindings/dotnet/build-native.ps1): run by Windows PowerShell on hosts and guests where only the OS shell is guaranteed (Windows 7 targets per RT-2454 included). Revisit per script: where the agent already runs (Migrate-Iis), Rust via the existing agent is the plan; until a differential test proves identical IIS state it stays.
- E5 In-container build scripts (scripts/release/machine-build.sh, scripts/xbuild/Dockerfile, scripts/build-dl-agent.sh): they execute inside the Fly `rust:1-bookworm` build container, which has only bash and cargo and no Go; `dlops fly-build` embeds machine-build.sh as /build.sh and hashes the Dockerfile only into the warm-image tag (RT-3613: setup.sh is gone; its steps are RUN lines in the Dockerfile and the xbuildSetup list in tools/dlops/xbuildsetup.go, injected into /build.sh). RT-3608 ported every host-side release script (rel, canary, fly-build, warm-setup, client-copy, check-release-keys, live-sql*) to tools/dlops; build-dl-agent.sh carries its own small key guard for the same reason. Revisit when the build image ships a dlops binary.
- E4 Workers wasm glue (services/agent-hub/src/wasm/*.ts, services/agent-hub/vitest.config.ts): the Cloudflare Workers runtime instantiates wasm only from JS, so a thin TS loader (RT-3566, 73 lines) and the vitest wasm plugin are required while the hub runs as a TS Worker; they go when the whole Worker moves to Rust (workers-rs).

## Roadmap (ordered)

Each step: acceptance is a differential test, old and new implementation run on the same recorded inputs with byte-equal (or normalized-equal) outputs, before the old code is deleted. Estimates in sprints of one working week for one session.

| # | Target | Size | Approach | Acceptance | Estimate |
|---|---|---|---|---|---|
| 1a | agent-hub heartbeat and update-offer routes (hottest; RT-3566 B) | about 1,500 lines TS incl. tests (to confirm in B) | Rust (wasm worker) or Go handler, behind a route flag; TS stays as fallback | replay recorded heartbeat/update-offer requests against both, compare status, headers and body; p95 not worse | 1 |
| 1b | remaining agent-hub routes, hottest first by request count | about 16,000 | one route group per PR; shared types first | per-route recorded replay (as 1a); TS test suite ported as Rust/Go tests case by case | 6 to 8 |
| 1c | delete services/agent-hub TS, drop from allowlist | n/a | after 1b all green for two weeks | langratchet check shows pct up by the removed lines | 0.5 |
| 2 | scripts/release/*.sh (rel.sh, lib.sh), scripts/build-dl-agent.sh follow-ups | 510 + 194 | Go tool under tools/ (extends 0017: that ADR kept bash drivers as already-native) | run old and new on a dry-run release, diff the produced file list, hashes and manifest | 1.5 |
| 3 | scripts/twin, sr-sql-ro, perf, xbuild, vault shell | about 570 | Go subcommands | same dry-run output diff; vault unseal tested against dev vault | 1 |
| 4 | JS: publish-cargo-run.mjs (200 lines, 0017 A5), perf probes, latency-probe, ops-registry, schema scripts | about 865 | Go; publish-cargo-run keeps env scrub, `unshare -rn`, temp worktree, hub PUT | test ports node child_process pins as Go exec tests; hub PUT replayed against a stub | 2 |
| 5 | Review E1 to E3 once steps 1 to 4 land | n/a | owner decision per exception | ADR amendment | 0.25 |

Total about 12 to 14 sprints. Order is by value over cost: step 1a first (hot path, shared with RT-3566 B), then 1b (largest block, 40% of all remaining lines), then the small script steps that remove the last foreign build tooling.

## Guard and ratchet

- `go run -C tools/langratchet . guard` (pre-commit): fails when `git diff --cached --name-status` adds (A, or copy) a file with a non-Rust/Go code extension not matched by `docs/metrics/rust-go-allow.txt`. Every allowlist line cites an ADR; a line without one is an error.
- `go run -C tools/langratchet . check` (pre-push): fails when the measured pct is below the baseline in `docs/metrics/rust-go.json`. After a port lands, raise the baseline by re-running `measure` and committing the new file.
- Hooks: `lefthook.yml` at the repo root. Install per clone with `lefthook install`; nothing is installed globally. Both commands need `scc` on PATH (or `SCC=/path/to/scc`).
- The allowlist entry `services/agent-hub/test/**` is transitional: it admits differential tests (TS oracle vs Rust) while routes are ported, and is removed in step 1c. `services/agent-hub/src/` admits no new TS file; existing files may only be edited or deleted.
