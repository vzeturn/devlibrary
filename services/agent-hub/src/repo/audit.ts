import { runIo, runIoJson } from '../wasm/hubCore';

export interface AuditRow {
  id: number;
  at: number;
  actor: string;
  method: string;
  path: string;
  body: string | null;
  status: number | null;
  error: string | null;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
/** Writes the entry before the change runs; returns its id. */
export const insertAudit = async (db: D1Database, row: Omit<AuditRow, 'id' | 'status' | 'error'>): Promise<number> =>
  Number(await runIo(db, 'insertAudit', row.at, row.actor, row.method, row.path, row.body));

export const finishAudit = (db: D1Database, id: number, status: number, error: string | null) => runIo(db, 'finishAudit', id, status, error).then(() => undefined);

export interface AuditFilter {
  since?: number | undefined;
  actor?: string | undefined;
  path_prefix?: string | undefined;
  path_contains?: string | undefined;
  limit: number;
}

/** Newest first. */
export const listAudit = (db: D1Database, f: AuditFilter) => runIoJson<AuditRow[]>(db, 'listAudit', f.since, f.actor, f.path_prefix, f.limit, f.path_contains);
