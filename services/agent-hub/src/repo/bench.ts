import { runIo, runIoJson } from '../wasm/hubCore';

export interface BenchRow {
  id: string;
  tenant_id: string;
  site_id: string;
  label: string;
  enroll_code_id: string;
  steps_enc: string;
  created_at: number;
  expires_at: number;
  fetch_count: number;
  max_fetches: number;
  revoked_at: number | null;
}

export type BenchListRow = Omit<BenchRow, 'steps_enc'> & { code_used_at: number | null };

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
export const insertBench = (db: D1Database, row: Omit<BenchRow, 'fetch_count' | 'revoked_at'>) =>
  runIo(db, 'insertBench', row.id, row.tenant_id, row.site_id, row.label, row.enroll_code_id, row.steps_enc, row.created_at, row.expires_at, row.max_fetches).then(() => undefined);

/** Counts one fetch and returns the bundle, atomically; null when unknown, expired, revoked or used up. */
export const takeFetch = async (db: D1Database, id: string, now: number): Promise<BenchRow | null> =>
  (await runIoJson<BenchRow[]>(db, 'takeFetch', id, now))[0] ?? null;

export const listBench = (db: D1Database) => runIoJson<BenchListRow[]>(db, 'listBench');

/** Revokes the bundle and its enrolment code when still unused, together; false when unknown or already revoked. */
export const revokeBench = async (db: D1Database, id: string, now: number) => (await runIo(db, 'revokeBench', id, now)) === '1';
