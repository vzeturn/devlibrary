import { runIo } from '../wasm/hubCore';

// The SQL lives in crates/dl-hub-core/src/host_io.rs (RT-3590 slice 15).
export async function isAdopted(db: D1Database, agentId: string): Promise<boolean> {
  return (await runIo(db, 'isAdopted', agentId)) === '1';
}

export async function adoptAgent(db: D1Database, agentId: string, by: string, now: number): Promise<void> {
  await runIo(db, 'adoptAgent', agentId, by, now);
}
