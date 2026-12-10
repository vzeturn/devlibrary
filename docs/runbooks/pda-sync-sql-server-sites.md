# PDA Order (pda-sync): SQL Server sites, before and after a release

RT-2017. Audience: whoever installs or upgrades dl-agent with the pda-sync module at a customer whose
SMILE POS runs on SQL Server. Mode switching itself is in `pda-sync-registry-switch.md`.

## Supported servers

- SQL Server 2017 and 2022 are the versions the live tests run on (`scripts/live-sql.sh` defaults to
  `2022-latest` and `2017-latest`). Any other version is untested: run the live tests on that tag first
  (`crates/dl-agent-pda-sync/scripts/live-sql.sh <tag>`).
- SQL Server 2008 and 2008 R2 (major 10, RT-2467/RT-2494 An Lam): the preflight accepts major 10 and the
  enroll bootstrap (scripts 050..270 and the narrowing probes) uses only 2008 T-SQL (`sp_addrolemember`,
  `sp_droprolemember`, `IS_MEMBER`). `tests/sql_2008_compat.rs` fails on any 2012+ only construct in those
  scripts and in the SQL of `src/commands` (order, folio, money card, stock, A/R, counters). No 2008 engine runs
  in CI (no container image exists), so this is a static guard plus the fake-server tests, not a live run.
  The write path (RT-2467 phase 2) uses no `THROW`, `TRY_CAST`/`TRY_CONVERT`, `CONCAT`, `IIF`,
  `STRING_SPLIT`, `OFFSET/FETCH` or ordered window. Two behaviours differ from a 2012+ server only in form:
  a refusal is `RAISERROR(N'[#n] text', 16, 1); RETURN;` (number 50000 on the wire; `CommandError::sql_number`
  reads the `[#n]` tag, so 1205/1222 retry, 229/230/262 missing grants and 51101/51102 refusals still match),
  and a guarded cast (`CASE WHEN s NOT LIKE '%[^0-9]%' AND LEN(s) <= 9 THEN CAST(...)`) gives NULL for a negative
  or scientific-notation text where `TRY_CAST` accepted it; counters, the POS date, the hotel interface type and
  the stock tail are non-negative digits in practice.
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

## Moving one customer from the old agent (PdaSyncAgent) to dl-agent

Source: `docs/plans/2026-11-19-pda-sync-plan.md` (owner rule, §2 minimum procedure, §3 requests, §4).

- Owner rule (2026-11-19): every site uninstalls ALL old agents (the C# and the Rust `PdaSyncAgent`)
  and enrols dl-agent fresh. There is no in-place takeover.
- Never run two agents at once: both would capture, relay prints and lease commands. The journal
  (`dbo.Pda_SyncCommandLog` in SMILE_POS) keeps commands exactly-once, but prints could double. Uninstall
  first.
- A fresh enrol sends a full snapshot of every stream (cursors are per `agent_id`). Expect hours of
  upload, during which the PDA reads lag.

Order of work:

1. Pick a quiet window: after end of day, all checks closed, no POS activity.
2. Run `capture_dry_run` on the site first (module command, `crates/dl-agent-pda-sync/src/module/commands.rs`)
   to get the row count per table and size the upload.
3. Uninstall the old agent (next section), then run `dl-agent pda-enroll` in the same session
   (`crates/dl-agent/src/pda_enroll_cmd.rs`, contract `docs/contracts/pda-enroll.json`; one enrol code per
   site from the PDA cloud admin), so the gap is minutes with no POS writes.
4. Revoke the old agent in the PDA cloud (the existing `DELETE /agents/{id}` admin action). Check which
   agent is current first, so the new one is not revoked.
5. After the first snapshot completes, send `sync.verify` once: stale ledger and master rows deleted in
   the gap heal by key repair. Open-check tables are never compared, which is why step 1 needs all
   checks closed; deleted `CashierRVC` rows stay (known limit).

## Removing the old agent

- The SQL sync agent is the print relay at sites without a speaker (ADR 0098). Do not uninstall it
  without its replacement: dl-agent with pda-sync relays prints (one relay per branch, ADR 0026), so the
  uninstall and `dl-agent pda-enroll` belong to the same session. Uninstalling without the replacement
  stops kitchen printing.
- What the removal does (plan slice B3, hub `install/pdaLegacy.ts`; that file is planned and not yet in
  this repo, so until it ships an operator does the same by hand): stop and delete the `PdaSyncAgent`
  service and any `PdaSyncAgent*` scheduled task, then rename `%ProgramData%\MM\SyncAgent` to
  `SyncAgent.retired-<date>`. Never delete the folder.
- Rollback: rename `SyncAgent.retired-<date>` back to `%ProgramData%\MM\SyncAgent` (and remove dl-agent's
  pda-sync enrolment first, so two agents never run at once).

### Per-customer checklist

- [ ] Window agreed: after end of day, no POS activity.
- [ ] All checks closed.
- [ ] `capture_dry_run` ran; row counts noted, upload time accepted.
- [ ] Enrol code for this site issued in the PDA cloud.
- [ ] Every old agent (C# and Rust `PdaSyncAgent`) found on the machine.
- [ ] `PdaSyncAgent` service stopped and deleted; `PdaSyncAgent*` scheduled tasks deleted.
- [ ] `%ProgramData%\MM\SyncAgent` renamed to `SyncAgent.retired-<date>` (not deleted).
- [ ] `dl-agent pda-enroll` ran in the same session.
- [ ] Heartbeat `commands` lists the site's verbs; a kitchen print came out once (relay live, not doubled).
- [ ] Old agent revoked in the PDA cloud (`DELETE /agents/{id}`), current agent checked first.
- [ ] First snapshot complete, then `sync.verify` sent once.
- [ ] Site events watched for `SQL_GRANT_APPLIED` and Error events.

## Never

- Point `PDA_SYNC_TEST_SQL` at a customer server: the tests create and drop databases and logins.
- Print or store the `sa` or `pda_sync` password; the scripts generate a random one per run.
