import { runIo, runIoJson } from '../wasm/hubCore';

export interface SnapshotRow {
  id: string;
  agent_id: string;
  tenant_id: string;
  site_id: string;
  db_name: string;
  schema_hash: string;
  server_version: string;
  agent_version: string;
  table_count: number;
  routine_count: number;
  payload_json: string;
  first_seen: number;
  last_seen: number;
}

export type SnapshotSummaryRow = Omit<SnapshotRow, 'payload_json'>;

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
/** Stores a database snapshot; the same structure again only moves `last_seen`. */
export const saveSnapshots = (db: D1Database, rows: SnapshotRow[]) =>
  runIo(
    db,
    'saveSnapshots',
    ...rows.flatMap((r) => [r.id, r.agent_id, r.tenant_id, r.site_id, r.db_name, r.schema_hash, r.server_version, r.agent_version, r.table_count, r.routine_count, r.payload_json, r.first_seen]),
  ).then(() => undefined);

export const listSnapshots = (db: D1Database, agentId: string | null) => runIoJson<SnapshotSummaryRow[]>(db, 'listSnapshots', agentId);

export const getSnapshot = (db: D1Database, id: string) => runIoJson<SnapshotRow | null>(db, 'getSnapshot', id);

/** The newest snapshot of each database, for the given agents (all agents when empty). */
export const latestPerDatabase = (db: D1Database, agentIds: string[]) => runIoJson<SnapshotRow[]>(db, 'latestPerDatabase', ...agentIds);
