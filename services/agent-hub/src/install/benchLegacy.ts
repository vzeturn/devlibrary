/**
 * The part of the bench script (RT-0164) that deals with the older per-product agents: lists them
 * (`remove_legacy: false`) or removes them before anything is installed (`remove_legacy: true`):
 * their scheduled tasks are unregistered, their services stopped and deleted, and their data,
 * identity and install folders renamed to `<dir>.bench-old-<yyyyMMddHHmmss>` (never deleted).
 * SQL Server services, `dl-agent` and anything not matched are never touched.
 *
 * Same rules as the rest of the script: Windows PowerShell 2.0 syntax, no backticks and no
 * dollar-brace, so it lives in a raw string; the text is in Rust (`crates/dl-hub-core/src/scripts`, RT-3590).
 */

/**
 * Windows services of the per-product agents dl-agent takes over (E-Invoice, SmilePmsAgent,
 * SmilePmsDeviceAgent, SmileHLAgent, MM.Arrival.Agent, MM.Membership.Agent, SRBackup,
 * PdaSyncAgent), matched case-insensitively against name, display name and path; scheduled tasks
 * are matched against their path, name and action.
 */
export const LEGACY_SERVICE_PATTERN =
  'mmei|e-?invoice|smile ?pms|smile ?hl|mm\\.arrival|mm\\.membership|arrival\\.agent|membership\\.agent|srbackup|pda ?sync';

/** SQL Server's own services, by name: never touched even when a named instance matches the pattern (MSSQL$SMILEPMS). */
export const SQL_SERVICE_PATTERN =
  '^(mssql|sqlagent|sqlserveragent|sqlbrowser|sqlwriter|sqltelemetry|ssistelemetry|ssastelemetry|msolap|mssqlserverolapservice|mssqlfdlauncher|reportserver|sqlserverreportingservices|msdtsserver)';
/** ... and by binary. */
export const SQL_BINARY_PATTERN = '\\\\microsoft sql server\\\\|sqlservr\\.exe|sqlagent\\.exe|sqlbrowser\\.exe|sqlwriter\\.exe';
