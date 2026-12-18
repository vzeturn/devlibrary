import { runIo, runIoJson } from '../wasm/hubCore';

export interface TenantRow {
  id: string;
  name: string;
  demo: number;
  created_at: number;
  updated_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io.rs (RT-3590 slice 15).
export const upsertTenant = (db: D1Database, t: { id: string; name: string; demo: boolean }, now: number) =>
  runIo(db, 'upsertTenant', t.id, t.name, t.demo ? 1 : 0, now).then(() => undefined);
export const getTenant = (db: D1Database, id: string) => runIoJson<TenantRow | null>(db, 'getTenant', id);
export const listTenants = (db: D1Database) => runIoJson<TenantRow[]>(db, 'listTenants');
export const ensureSite = (db: D1Database, tenantId: string, siteId: string, now: number) =>
  runIo(db, 'ensureSite', tenantId, siteId, now).then(() => undefined);
