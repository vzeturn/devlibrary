import { runIo, runIoJson } from '../wasm/hubCore';
import type { ProblemReport } from '../domain/schemas';

export interface ReportRow {
  agent_id: string;
  fingerprint: string;
  tenant_id: string;
  severity: string;
  module: string;
  code: string;
  command: string;
  message: string;
  context: string;
  first_seen: number;
  last_seen: number;
  count: number;
  agent_version: string;
  os: string | null;
  hostname: string | null;
  received_first_at: number;
  received_last_at: number;
}

export interface ReportFilter {
  tenant_id?: string;
  severity?: string;
  fingerprint?: string;
  version?: string;
  limit: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/reports.rs (RT-3590 slice 17).

/** Upserts by (agent_id, fingerprint): counts add up, first_seen stays, the latest version wins. */
export async function upsertReports(db: D1Database, agentId: string, tenantId: string, reports: ProblemReport[], now: number): Promise<void> {
  if (reports.length === 0) return;
  await runIo(
    db,
    'upsertReports',
    agentId,
    tenantId,
    now,
    ...reports.flatMap((r) => [
      r.fingerprint, r.severity, r.module, r.code, r.command, r.message, JSON.stringify(r.context), r.first_seen, r.last_seen, r.count, r.agent_version, r.os ?? null, r.hostname ?? null,
    ]),
  );
}

export const listReports = (db: D1Database, f: ReportFilter) =>
  runIoJson<ReportRow[]>(db, 'listReports', f.tenant_id ?? null, f.severity ?? null, f.fingerprint ?? null, f.version ?? null, f.limit);
