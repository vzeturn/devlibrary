/**
 * The bench script served at `/bench/<token>` (RT-0164 BENCH): one `irm … | iex` on a test PC
 * removes the older per-product agents (`remove_legacy`, see `benchLegacy.ts`; older bundles only
 * list them), applies the SQL fixups to the restored copy, installs dl-agent on canary for a demo
 * tenant (no `-Replace`), registers the SQL databases,
 * runs each product's setup step and the self test. Windows PowerShell 5.1 (parses on 2.0: no JSON cmdlets, no
 * `::new()`, no `[ordered]`). Like `script.ts`, the body is free of backticks and dollar-brace so it
 * lives in a raw template literal; the generated data block replaces `__DATA__`.
 *
 * Secrets (enrolment code, env values, SQL password) are only in memory: never printed, never on a
 * command line, removed from the environment after each step; any agent output line that contains
 * one is masked before it reaches the console or the log.
 */
import type { BenchStep, SqlFixup } from '../domain/bench';
import { toBase64 } from '../lib/crypto';
import { call } from '../wasm/hubCore';
import { ARRIVAL_LEGACY_SQL_BODY } from './arrival';
import { LEGACY_SERVICE_PATTERN, SQL_BINARY_PATTERN, SQL_SERVICE_PATTERN } from './benchLegacy';

export { LEGACY_SERVICE_PATTERN, SQL_BINARY_PATTERN, SQL_SERVICE_PATTERN } from './benchLegacy';

/** A PowerShell single-quoted literal: quote characters (ASCII and the typographic ones PowerShell also honours) are doubled. */
export function psQuote(value: string): string {
  return `'${value.replace(/['‘’‚‛]/g, (q) => q + q)}'`;
}

function psArray(items: readonly string[]): string {
  return items.length ? `@(${items.map(psQuote).join(', ')})` : '@()';
}

function psStep(s: BenchStep): string {
  const env = Object.entries(s.env)
    .map(([k, v]) => `${psQuote(k)} = ${psQuote(v)}`)
    .join('; ');
  return `  @{ Setup = ${psQuote(s.setup)}; Argv = ${psArray(s.args)}; Env = @{ ${env} } }`;
}

function psFixup(f: SqlFixup, i: number): string {
  const sql64 = f.sql_inline === undefined ? '' : toBase64(new TextEncoder().encode(f.sql_inline));
  return [
    `  @{ Name = ${psQuote(f.name ?? `fixup ${i + 1}`)}; Database = ${psQuote(f.database)}`,
    `Url = ${psQuote(f.sql_url ?? '')}; Sha256 = ${psQuote(f.sha256 ?? '')}; Sql64 = ${psQuote(sql64)} }`,
  ].join('; ');
}

export interface BenchScriptInput {
  hub: string;
  label: string;
  tenant_id: string;
  site_id: string;
  expires_at: number;
  code: string;
  steps: BenchStep[];
  sql_databases: string[];
  sql_fixups: SqlFixup[];
  /** Registered and fixed-up databases plus those named by `{{SQL:…}}` placeholders. */
  sql_names: string[];
  /** A step uses `{{SQL_SERVER}}`/`{{SQL_USER}}`/`{{SQL_PASSWORD}}`/`{{SQL_AUTH}}`: SQL Server is asked for. */
  sql_parts: boolean;
  /** Remove the older per-product agents before anything is installed (otherwise only list them). */
  remove_legacy: boolean;
  /** Windows authentication: grant NT AUTHORITY\\SYSTEM db_owner in `sql_databases`. */
  sql_grant_service: boolean;
  /** Also granted (and created when missing): databases a module creates itself, see `grantCreateOf`. */
  sql_grant_create?: string[];
}

export function benchScript(b: BenchScriptInput): string {
  const expires = new Date(b.expires_at * 1000).toISOString().slice(0, 16).replace('T', ' ') + ' UTC';
  const data = [
    `$Hub = ${psQuote(b.hub)}`,
    `$Label = ${psQuote(b.label)}`,
    `$Tenant = ${psQuote(b.tenant_id)}`,
    `$Site = ${psQuote(b.site_id)}`,
    `$Expires = ${psQuote(expires)}`,
    `$Code = ${psQuote(b.code)}`,
    `$SqlDatabases = ${psArray(b.sql_databases)}`,
    `$SqlNames = ${psArray(b.sql_names)}`,
    `$SqlGrantCreate = ${psArray(b.sql_grant_create ?? [])}`,
    `$Steps = @(\n${b.steps.map(psStep).join(',\n')}\n)`,
    `$Fixups = @(\n${b.sql_fixups.map(psFixup).join(',\n')}\n)`,
    `$SqlParts = ${b.sql_parts ? '$true' : '$false'}`,
    `$RemoveLegacy = ${b.remove_legacy ? '$true' : '$false'}`,
    `$SqlGrantService = ${b.sql_grant_service ? '$true' : '$false'}`,
    `$LegacyPattern = ${psQuote(LEGACY_SERVICE_PATTERN)}`,
    `$SqlServicePattern = ${psQuote(SQL_SERVICE_PATTERN)}`,
    `$SqlBinaryPattern = ${psQuote(SQL_BINARY_PATTERN)}`,
  ].join('\n');
  const legacy = call('script', 'bench_legacy');
  return call('script', 'bench', '__LEGACY__', legacy, '__ARRIVAL__', ARRIVAL_LEGACY_SQL_BODY, '__DATA__', data);
}
