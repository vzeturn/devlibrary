import { runIo, runIoJson } from '../wasm/hubCore';

export interface EdgeCertRow {
  agent_id: string;
  name: string;
  lan_ip: string;
  csr: string;
  spki: string;
  dns_ip: string | null;
  cert_pem: string | null;
  cert_spki: string | null;
  not_after: number | null;
  agent_not_after: number | null;
  command_id: string | null;
  last_error: string | null;
  next_attempt_at: number;
  updated_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
export const getEdgeCert = (db: D1Database, agentId: string) => runIoJson<EdgeCertRow | null>(db, 'getEdgeCert', agentId);

/** The agent holding `name`, ignoring revoked agents (their rows are dropped: a replaced host takes the name over). */
export const nameOwner = async (db: D1Database, name: string): Promise<string | null> =>
  (await runIoJson<{ agent_id: string } | null>(db, 'nameOwner', name))?.agent_id ?? null;

/** Stores what the agent reported; a changed key clears the retry delay. */
export const saveReport = (db: D1Database, r: Pick<EdgeCertRow, 'agent_id' | 'name' | 'lan_ip' | 'csr' | 'spki' | 'agent_not_after' | 'updated_at'>) =>
  runIo(db, 'saveReport', r.agent_id, r.name, r.lan_ip, r.csr, r.spki, r.agent_not_after, r.updated_at).then(() => undefined);

export const setDnsIp = (db: D1Database, agentId: string, ip: string) => runIo(db, 'setDnsIp', agentId, ip).then(() => undefined);

export const saveCert = (db: D1Database, agentId: string, pem: string, spki: string, notAfter: number) => runIo(db, 'saveCert', agentId, pem, spki, notAfter).then(() => undefined);

export const setCommand = (db: D1Database, agentId: string, commandId: string) => runIo(db, 'setCommand', agentId, commandId).then(() => undefined);

export const setError = (db: D1Database, agentId: string, error: string, nextAttemptAt: number) => runIo(db, 'setError', agentId, error.slice(0, 500), nextAttemptAt).then(() => undefined);

/** Rows of agents still in service. */
export const liveEdgeCerts = (db: D1Database) => runIoJson<EdgeCertRow[]>(db, 'liveEdgeCerts');
