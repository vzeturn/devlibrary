import { runIo, runIoJson } from '../wasm/hubCore';

export interface ProductKeyRow {
  id: string;
  product: string;
  key_hash: string;
  label: string;
  created_at: number;
  last_used: number | null;
  revoked_at: number | null;
}

export type ProductKeyView = Omit<ProductKeyRow, 'key_hash'>;

// The SQL lives in crates/dl-hub-core/src/host_io.rs (RT-3590 slice 15).
export const insertProductKey = (db: D1Database, r: Omit<ProductKeyRow, 'last_used' | 'revoked_at'>) =>
  runIo(db, 'insertProductKey', r.id, r.product, r.key_hash, r.label, r.created_at).then(() => undefined);

/** The live key with this hash, or null when unknown or revoked. */
export const findLiveKey = (db: D1Database, hash: string) => runIoJson<ProductKeyRow | null>(db, 'findLiveKey', hash);
export const touchProductKey = (db: D1Database, id: string, now: number) => runIo(db, 'touchProductKey', id, now).then(() => undefined);
export const listProductKeys = (db: D1Database) => runIoJson<ProductKeyView[]>(db, 'listProductKeys');
export const revokeProductKey = async (db: D1Database, id: string, now: number) => (await runIo(db, 'revokeProductKey', id, now)) === '1';
