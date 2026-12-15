# devlibrary: rules for sessions

- dl-agent releases target windows-x86_64 + windows7-x86_64 (owner 2026-12-08 RT-2454; `tools/dlops/rellib.go` default `REL_TARGETS`).

## Gotchas

- RT-3566: before writing new Rust/Go code search `docs/shared-modules.md` and `crates/`; shared modules live here and projects import them; a new shared crate gets a catalog row.

- RT-3075: after the 2.x migration the launcher sits at the 1.x exe path and receives the 1.x verbs (`relaunch`, `watchdog`, ...): it must dispatch on the first argument (`dl-agent-launcher/src/invocation.rs`), never supervise on an unknown one.

- RT-3075: a `--migration` build (launcher exe with embedded payload, e.g. 2.0.5) stays on canary: launcher-2.0.0 hosts read stable and lack the `DL-LAUNCHER-EXE-MARK/1` check, so they would install it as their payload. Move stable launcher hosts with a launcher self-update (`REL_KIND=launcher`) or a bare payload; `scripts/build-dl-agent.sh` fails when the mark is misplaced.

- RT-2195: before merging a `dl-agent-pda-sync` / `dl-parity-oracle` / `dl-tds` change run `go run -C tools/dlops . pda-sync-gate` (POS WIN parity replay; GitHub Actions does not run). Stage files before judging a commit: a failed `git commit` leaves them staged.

- RT-3050: on macOS run the pda-sync gate inside Linux (`PDA_GATE_LIVE_CMD="go run -C tools/dlops . live-sql-docker parity_replay_live parity_oracle_live"`): host-run bootstrap needs Encrypt::Required and dl-tls has no macOS backend ("TLS is not available"), which reads like an unreachable SQL Server.

- RT-2195: a new or changed SQL text in `dl-agent-pda-sync` must also be registered in `commands/sqlreg` (else registry wire mode answers `not a registered statement`), re-pinned (`DL_WRITE_PINS=1` on `dl-agent-ops --test sql_pins` and `--lib sql_variants`) and merged into the ops registry (header of `tests/registry_ops.rs`).

- RT-2017: a pda-sync bootstrap step's exists check must mirror its script in every database it touches, else the step never reads as done (see `bootstrap/narrow_check.rs`).
