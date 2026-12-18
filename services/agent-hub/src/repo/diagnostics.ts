import { runIo, runIoJson } from '../wasm/hubCore';

export interface DiagnosticsRow {
  id: string;
  agent_id: string;
  tenant_id: string;
  site_id: string;
  r2_key: string;
  size: number;
  sha256: string;
  command_id: string;
  agent_version: string;
  created_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
export const insertDiagnostics = (db: D1Database, row: DiagnosticsRow) =>
  runIo(db, 'insertDiagnostics', row.id, row.agent_id, row.tenant_id, row.site_id, row.r2_key, row.size, row.sha256, row.command_id, row.agent_version, row.created_at).then(() => undefined);

/** Whether a bundle was already stored for `commandId` (each command uploads once). */
export const diagnosticsForCommand = async (db: D1Database, commandId: string) => (await runIo(db, 'diagnosticsForCommand', commandId)) === '1';

/** Bundles an agent uploaded at or after `since`. */
export const countDiagnosticsSince = async (db: D1Database, agentId: string, since: number) => Number(await runIo(db, 'countDiagnosticsSince', agentId, since));

export interface DiagnosticsFilter {
  agent_id?: string | undefined;
  tenant_id?: string | undefined;
  limit: number;
}

/** Newest first. */
export const listDiagnostics = (db: D1Database, f: DiagnosticsFilter) => runIoJson<DiagnosticsRow[]>(db, 'listDiagnostics', f.agent_id, f.tenant_id, f.limit);

export const getDiagnostics = (db: D1Database, id: string) => runIoJson<DiagnosticsRow | null>(db, 'getDiagnostics', id);
