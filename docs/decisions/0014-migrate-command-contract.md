# 0014. One `migrate.run` contract across RT, agent-hub and dl-agent

- Status: accepted 2026-12-05
- Date: 2026-12-05
- Scope: request-tracking (Check-In migration driver), `services/agent-hub` (`POST /rt/v1/agents/:id/commands`),
  `crates/dl-agent` (`migrate_cmd`), the product tool `Migrate-Iis.ps1` of azolo-checkinonline (read only)
- Fixture: [`docs/contracts/migrate-run.json`](../contracts/migrate-run.json) (contract `migrate-run/1`); request-tracking
  keeps a byte-for-byte copy in `test/onboarding/fixtures/migrate-run-contract.json`

## Context

RT `customer_migration_run` (dry run or run) for a Check-In arrival site never reached the old server. Three repos
each had their own idea of the command:

- RT sent `{kind: 'migrate.run', module: 'arrival', args: {tenant, site, dryRun, only}, secret: '<bare token>'}`.
- agent-hub's `commandBody` was `.strict()` without `secret`: every such call was 400 `invalid_body`, which RT shows
  as `hub_invalid`.
- dl-agent's `migrate.run` reads `args {module, site_ref, dry_run}` and `args.env` (`DL_AGENT_*` variables, the way
  remote attach delivers a secret, ADR 0003), and runs `Migrate-Iis.ps1 -Site <ref> [-DryRun]`. A command-level
  `module: 'arrival'` sends it to the arrival module, which has no `migrate.run` handler.
- `Migrate-Iis.ps1` takes `-SitePath` (the folder holding `wwwroot`), `-CloudUrl`, `-DryRun`, `-NonInteractive`
  and reads the token from `MM_MIGRATION_TOKEN`; it prints one line `MM_MIGRATION_RESULT={"status": "dry_run|ok|failed",
  "counts": {...}}` only with `-NonInteractive`.

## Decision

One contract, `migrate-run/1`:

1. **RT -> hub** `POST /rt/v1/agents/:id/commands`:
   `{kind: 'migrate.run', args: {module, site_ref, dry_run, cloud_url}, secret: {DL_AGENT_MIGRATION_TOKEN: <token>}}`.
   No command-level `module` (the agent routes a moduleless `migrate.run` to `sys`). `site_ref` is the IIS site
   name RT got from `iis.survey` (or a folder); `cloud_url` is the product's address for that tenant (the
   `cloudUrl` of the Check-In migration token answer).
2. **hub** accepts `secret` only for `migrate.run`: 1 to 8 `DL_AGENT_[A-Z0-9_]+` names, one-line values up to 4096
   characters. It is stored in `commands.secret` (as for remote attach), never shown in an answer, the admin view
   or the audit row, delivered once inside the heartbeat as `args.env`, and cleared on delivery or expiry.
3. **hub -> agent**: `{kind: 'migrate.run', args: {module, site_ref, dry_run, cloud_url, env: {DL_AGENT_MIGRATION_TOKEN}}}`.
4. **agent -> tool**: `<data dir>/tools/Migrate-Iis.ps1 -NonInteractive -CloudUrl <cloud_url> [-SitePath <folder>] [-DryRun]`,
   where `<folder>` is the site's physical path from the machine's IIS (by name, case-insensitive, `%VAR%`
   expanded) or `site_ref` itself when it is a folder. A name that is no IIS site leaves `-SitePath` out (RT-2153):
   the tool's own `Find-ArrivalSites` picks the site and, with `-NonInteractive`, exits 3 when it finds none or several.
   Variables: `DL_AGENT_MIGRATION_TOKEN` -> `MM_MIGRATION_TOKEN`, `DL_AGENT_MIGRATION_CONNECTION_STRING` ->
   `MM_MIGRATION_CONNECTION_STRING`; the token is never in argv. `cloud_url` must be `https://` (or
   `http://localhost` / `http://127.0.0.1`), the tool's own check, and is required for `arrival`.
5. **tool -> agent**: the agent reads the last `MM_MIGRATION_RESULT=` line (or a bare JSON line), maps `status`
   `dry_run` -> `dry_run_ok`, `ok` -> `done`, keeps numeric counts (a yes/no count is 1/0) and drops everything else.
6. The fixture is the test of each side: RT builds `rt_to_hub.body`, the hub turns it into `hub_to_agent`, the agent
   turns that into `agent_to_tool` and `tool_stdout` into `agent_result`. A change to any side changes the fixture
   (new contract version) and all three tests.

## Consequences

- RT's `only` (left-out names) and `tenant` are not sent: the tool has no such options and re-sending is safe (it
  writes the same values again). The tenant is bound by the token.
- The three ship together: hub first (accepts the new body; RT's old body was already refused), then dl-agent 1.4.9,
  then RT. An agent before 1.4.9 still runs `-Site <name>` without `-NonInteractive` and fails.
- RT-2153: the agent installs the tool itself. `crates/dl-agent/assets/Migrate-Iis.ps1` is a byte-for-byte copy of
  azolo-checkinonline `deploy/migrate/Migrate-Iis.ps1` at commit c4961082 (CRLF, kept by `.gitattributes -text`),
  embedded in the signed agent binary (`include_bytes!`, no download). Before each arrival run the agent writes it to
  `<data dir>/tools/Migrate-Iis.ps1` when missing or different (temp file, then rename); only a failed write answers
  `the migration tool Migrate-Iis.ps1 is not installed: could not install it: <io error kind>`. A new product
  version of the tool reaches agents by copying it again and releasing the agent.
- RT-2153: an unknown site name (RT sends `MM-Arrival`, a machine may call the site `CheckInOnline`) no longer
  fails before the tool runs; the tool auto-detects the site. A tool failure (exit 2 to 6) answers `failed` with
  `the migration tool reported a failure (exit <n>: <meaning>)` and the tool's own `error` text (already
  secret-masked by the tool, scrubbed again, one line, at most 300 characters); exit 1 (any exception) keeps the
  fixed sentence only. Contract `migrate-run/1` and its fixture are unchanged.
