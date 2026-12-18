import { runIo, runIoJson } from '../wasm/hubCore';

export const ANY = '*';

export interface PauseRow {
  product: string;
  version: string;
  reason: string | null;
  created_at: number;
}

export interface HoldRow {
  tenant_id: string;
  site_id: string;
  product: string;
  reason: string | null;
  created_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
export const addPause = (db: D1Database, product: string, version: string, reason: string | null, now: number) =>
  runIo(db, 'addPause', product, version, reason, now).then(() => undefined);

export const getPause = (db: D1Database, product: string, version: string) => runIoJson<PauseRow | null>(db, 'getPause', product, version);

export const listHolds = (db: D1Database, tenantId?: string) => runIoJson<HoldRow[]>(db, 'listHolds', tenantId);

/** Whether a hold covers this agent's tenant (all sites) or site, for this product or all. */
export const isHeld = async (db: D1Database, tenantId: string, siteId: string, product: string) => (await runIo(db, 'isHeld', tenantId, siteId, product)) === '1';
