import { runIoJson } from '../wasm/hubCore';

export interface ConfigRow {
  agent_id: string;
  version: number;
  body: string;
  updated_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io.rs (RT-3590 slice 15).
export const getConfig = (db: D1Database, agentId: string) => runIoJson<ConfigRow | null>(db, 'getConfig', agentId);

/** Stores a new body and bumps the version by one; returns the new version. */
export const putConfig = (db: D1Database, agentId: string, body: string, now: number) => runIoJson<number>(db, 'putConfig', agentId, body, now);
