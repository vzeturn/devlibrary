import type { AgentRow, Channel } from '../env';
import { runIo, runIoJson } from '../wasm/hubCore';

export interface AgentListRow extends AgentRow {
  tenant_demo: number;
  heartbeat_at: number | null;
  heartbeat_version: string | null;
  heartbeat_body: string | null;
  degraded_modules: string | null;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
export const getAgent = (db: D1Database, id: string) => runIoJson<AgentRow | null>(db, 'getAgent', id);

export const getTenantDemo = async (db: D1Database, tenantId: string) => (await runIo(db, 'getTenantDemo', tenantId)) === '1';

/** `includeRevoked` is false for a list of live machines; a lookup by `agentId` passes true. */
export const listAgents = (db: D1Database, tenantId: string | undefined, agentId?: string, includeRevoked = true) =>
  runIoJson<AgentListRow[]>(db, 'listAgents', tenantId, agentId, includeRevoked ? 1 : 0);

export const setChannelOverride = async (db: D1Database, id: string, channel: Channel | null) => (await runIo(db, 'setChannelOverride', id, channel)) === '1';

export const revokeAgent = async (db: D1Database, id: string, now: number) => (await runIo(db, 'revokeAgent', id, now)) === '1';

/** Records a nonce; false when it was already used inside the replay window. */
export const recordNonce = async (db: D1Database, agentId: string, nonce: string, now: number, ttl: number) => (await runIo(db, 'recordNonce', agentId, nonce, now, ttl)) === '1';

export const pruneNonces = async (db: D1Database, before: number) => Number(await runIo(db, 'pruneNonces', before));
