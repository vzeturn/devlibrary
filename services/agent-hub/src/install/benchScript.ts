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
import { call } from '../wasm/hubCore';
import { ARRIVAL_LEGACY_SQL_BODY } from './arrival';

export { LEGACY_SERVICE_PATTERN, SQL_BINARY_PATTERN, SQL_SERVICE_PATTERN } from './benchLegacy';

/** A PowerShell single-quoted literal: quote characters (ASCII and the typographic ones PowerShell also honours) are doubled. */
export function psQuote(value: string): string {
  return `'${value.replace(/['‘’‚‛]/g, (q) => q + q)}'`;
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

/** The generated data block, built in Rust (RT-3590): arguments are flattened, see `crates/dl-hub-core/src/benchdata.rs`. */
export function benchData(b: BenchScriptInput): string {
  const items: string[] = [...b.sql_databases, ...b.sql_names, ...(b.sql_grant_create ?? [])];
  for (const s of b.steps) {
    const env = Object.entries(s.env);
    items.push(s.setup, String(s.args.length), ...s.args, String(env.length), ...env.flat());
  }
  for (const f of b.sql_fixups) items.push(f.name === undefined ? '0' : `1${f.name}`, f.database, f.sql_url ?? '', f.sha256 ?? '', f.sql_inline ?? '');
  const flags = [b.remove_legacy, b.sql_parts, b.sql_grant_service].map((x) => (x ? '1' : '0')).join('');
  const counts = [b.sql_databases.length, b.sql_names.length, b.sql_grant_create?.length ?? 0, b.steps.length, b.sql_fixups.length].join(',');
  if (items.some((i) => i.includes('\u0001'))) throw new Error('bench: control character in a value');
  return call(
    'benchData', b.hub, b.label, b.tenant_id, b.site_id, b.expires_at, b.code, flags,
    counts, items.join('\u0001'),
  );
}

export function benchScript(b: BenchScriptInput): string {
  const data = benchData(b);
  const legacy = call('script', 'bench_legacy');
  return call('script', 'bench', '__LEGACY__', legacy, '__ARRIVAL__', ARRIVAL_LEGACY_SQL_BODY, '__DATA__', data);
}
