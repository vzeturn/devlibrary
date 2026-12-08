# PDA Order (pda-sync): SQL Server sites, before and after a release

RT-2017. Audience: whoever installs or upgrades dl-agent with the pda-sync module at a customer whose
SMILE POS runs on SQL Server. Mode switching itself is in `pda-sync-registry-switch.md`.

## Supported servers

- SQL Server 2017 and 2022 are the versions the live tests run on (`scripts/live-sql.sh` defaults to
  `2022-latest` and `2017-latest`). Any other version is untested: run the live tests on that tag first
  (`crates/dl-agent-pda-sync/scripts/live-sql.sh <tag>`).
- The agent connects with `Encrypt=Required`; the server must accept TLS.

## Login and grants

- The module works as the `pda_sync` login. Bootstrap creates it through an administrator identity (see
  the crate README: LocalSystem, else the SMILE default login, else `--sql-admin-user`); the default
  login only creates `pda_sync` and is never altered.
- Bootstrap applies the grant scripts (`crates/dl-agent-pda-sync/assets/sql/`) on SMILE_POS and, when present,
  SMILE_FO and SMILE_BO; self-repair re-applies a missing step and logs one `SQL_GRANT_APPLIED` site event
  per step. Never give `pda_sync` db_owner or sysadmin.
- A FO or BO database created after bootstrap gets its grants at the next self-repair, not at once.

## Before shipping a release to SQL Server customers

1. Run the live tests in both SQL modes on a throwaway container, never on a customer database
   (each test creates and drops its own `pda_sync_test_*` database):

   ```
   HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-x -- \
     env PDA_SYNC_TEST_SQL_MODE=legacy bash crates/dl-agent-pda-sync/scripts/live-sql-host.sh <test binaries>
   HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-x -- \
     env PDA_SYNC_TEST_SQL_MODE=registry bash crates/dl-agent-pda-sync/scripts/live-sql-host.sh <test binaries>
   ```

   The test binaries are every `tests/*_sql.rs`, `tests/*_live*.rs` and `tests/live_*.rs`.
   `MSSQL_TAG=2017-latest` runs the same pass on SQL Server 2017.
2. Both runs must end with exit 0 and no `skipped: PDA_SYNC_TEST_SQL is not set` line (a skip is not a
   pass).
3. Then the canary order of `pda-sync-registry-switch.md`: azolo-demo first, one live site for 7 days,
   then the rest.

## At the site after the upgrade

- Heartbeat `commands` lists the verbs the site runs; a missing verb means an older agent build.
- Watch the site events for `SQL_GRANT_APPLIED` (self-repair) and any Error event (it also reaches the hub
  as a problem report with its code).
- A command refused with `registry: not a registered statement` in `last_error` means the site runs in
  registry mode with a statement the registry does not know: switch the site back to legacy
  (`pda-sync-registry-switch.md`) and open a request; nothing of the refused command was written.

## Never

- Point `PDA_SYNC_TEST_SQL` at a customer server: the tests create and drop databases and logins.
- Print or store the `sa` or `pda_sync` password; the scripts generate a random one per run.
