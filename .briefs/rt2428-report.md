# RT-2428 report: pda-sync enroll SQL connect

Status: DONE_WITH_CONCERNS (code committed; final test run detached on the shared runner, result not yet read)

## Root cause (A1)
- `crates/dl-agent-pda-sync/src/bootstrap/admin.rs` `admin_connection` (~line 397) builds the setup connection with `.with_encrypt(dl_tds::Encrypt::Required)` (whole-session TLS). `config/sql.rs` `agent_connection` (~line 70) does the same for the runtime and probe.
- `crates/dl-agent-pda-sync/src/config/sql.rs` `connect`/`encrypted_rungs` (from ba07246, PR #399) stepped down only to TLS 1.0 and **kept Encrypt::Required**. There was no further step.
- The working path is the dl-agent sql module. Its connections default to `Encrypt::Off` (only the login is encrypted), and its ladder in `crates/dl-agent/src/sql/transport.rs` `ladder` (~76-91) is AsConfigured -> Tls10 (login-only) -> Unencrypted, for a Windows login or a local host (`clear_allowed`).
- SQL Server 2008 R2 RTM-class servers (KALAM-SMILE) reset both TLS 1.2 and a fully encrypted TLS 1.0 session (see the dl-tds fake-server test `tls10_only_sql_2008_r2_errors_are_tls_errors_until_unencrypted`, `crates/dl-tds/src/client_legacy_tests.rs` ~365-430). The agent therefore connects on its tls1.0 login-only rung, while enroll gets an Io reset.
- That Io error maps to number = raw_os_error or 0, severity 20 (`reporting/sql_error.rs` ~123), which becomes SQL_UNREACHABLE "(error 0)" (`capture/failure.rs` `code_for` ~82, `admin.rs` `connect_failure` ~112, which also dropped the transport text).
- Instance parsing is not the cause: `.` and `localhost,1433` both resolve to host localhost:1433. Neither is SSPI: both paths use integrated auth for the windows credential.
- Caveat: this is pinned from code plus the fake-server behaviour, not from the site log. It assumes the site's SQL resets a fully encrypted TLS 1.0 session, as 2008 R2 RTM does. A diagnostic was added too (below).

## Fix (A2)
- `config/sql.rs`: a private `Step` ladder AsConfigured -> Tls10 (still Required) -> **Tls10LoginOnly** (TLS 1.0, `Encrypt::Off`, the same as the sql module's tls1.0 rung).
  - The last step is added only when encrypt == Required and `transport::clear_allowed` holds (Windows login or this computer).
  - There is no clear-text step.
  - Tls10 steps are skipped when tls_min is already 1.0. Disabled gets a single step.
  - The settled step is cached (AtomicUsize) and clamped to the ladder length.
- Newer-TLS hosts are not weakened: the first step stays as configured, and steps are taken only on a handshake failure or reset (`transport::should_step_down`). A refused or timed-out dial, or a certificate error, does not step down.
- `bootstrap/admin.rs`: `with_transport_cause` adds `Cause: <scrubbed transport error>` to SQL_UNREACHABLE number-0 failures from `open()`. Login errors are unchanged.
- The runtime `pda_sync` connection (same `connect`) also gets the login-only step on local hosts or with a Windows login.
- CHANGELOG [Unreleased] entry added.

## Files changed
- crates/dl-agent-pda-sync/src/config/sql.rs (ladder and tests)
- crates/dl-agent-pda-sync/src/bootstrap/admin.rs (cause text and test)
- CHANGELOG.md

## Commit
- c3d4143 on branch rt-2428-enrol-sql-connect (base origin/main 48a0e71). Not pushed or merged.

## Tests (commands run remotely: `HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh <cmd>`, cwd = worktree)
- New tests:
  - `a_windows_login_to_this_computer_ends_on_tls10_login_only_like_the_sql_module` (covers `.`, `localhost,1433` and `(local)`)
  - `a_tls12_server_keeps_the_configured_encryption`
  - `a_sql_login_to_another_computer_never_goes_below_full_encryption`
  - `the_tls10_steps_are_left_out_when_they_cannot_help`
  - `an_unreachable_server_names_the_transport_error`
- `cargo fmt --all --check`: exit 0
- `cargo build --workspace`: exit 0
- `cargo clippy -p dl-agent-pda-sync --all-targets`: exit 0
- `cargo test --no-fail-fast -p dl-agent-pda-sync -p dl-tds -p dl-tls`:
  - Earlier run: pda-sync 898 passed, 1 failed. The failing test was the new admin test, which used severity 0. The test was fixed to severity 20, as Io errors are mapped.
  - Rerun after the fix: **not read**. Jobs j-20261208T193616-5e187b and j-20261208T194017-0cb93c detached on a busy runner. The first later reported "unknown job" via `heavy.sh --log`.
  - Main session: read job j-20261208T194017-0cb93c, or rerun the test command.

## Deviations
- The worktree is /Users/imac/Projects/working/wt/devlibrary-rt2428, not /Users/imac/Projects/devlibrary-wt/rt2428. The E6 guard denied the contract path.
- `--submit --wait` is refused in worker sessions, and the E1 guard limits status polls.

## Open risks
1. The final test run is unconfirmed (see above).
2. Whether 1.4.35 contains ba07246 is unknown (there are no tags). If it does not, the site lacks even the TLS 1.0 step.
3. The site's `encryption` setting and the actual reset were not confirmed against the site log (tools-20261209.log). The new Cause text will show it on the next try.
4. The runtime pda_sync connection to local or Windows-login servers can now settle on TLS 1.0 login-only, the same as the agent's sql module.
