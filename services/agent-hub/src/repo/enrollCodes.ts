import { runIo, runIoJson } from '../wasm/hubCore';

export interface EnrollCodeRow {
  id: string;
  code_hash: string;
  tenant_id: string;
  site_id: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  used_by_agent: string | null;
  revoked_at: number | null;
  /** Initial remote config (JSON) for the agent enrolled with this code; null = built-in default. */
  config: string | null;
  /** Product whose key minted the code; null = admin. */
  minted_by: string | null;
}

export interface NewAgent {
  id: string;
  public_key: string;
  hostname: string;
  os: string;
  arch: string;
  version: string;
  modules: string[];
  heartbeat_seconds: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/enroll_codes.rs (RT-3590 slice 17).
export const insertCode = (db: D1Database, row: Omit<EnrollCodeRow, 'used_at' | 'used_by_agent' | 'revoked_at'>) =>
  runIo(db, 'insertCode', row.id, row.code_hash, row.tenant_id, row.site_id, row.created_at, row.expires_at, row.config, row.minted_by).then(() => undefined);

export const findCodeByHash = (db: D1Database, hash: string) => runIoJson<EnrollCodeRow | null>(db, 'findCodeByHash', hash);

export const findCodeById = (db: D1Database, id: string) => runIoJson<EnrollCodeRow | null>(db, 'findCodeById', id);

/**
 * Claims the code, creates the agent, seeds its config from the code (when the code carries
 * one) and, for a product-minted code (tenant `<product>-<external_id>`), records the product
 * link, in one transaction; false when the code was taken meanwhile.
 */
export async function claimCodeAndCreateAgent(db: D1Database, codeId: string, agent: NewAgent, now: number): Promise<boolean> {
  const claimed = await runIo(db, 'claimCodeAndCreateAgent', codeId, agent.id, agent.public_key, agent.hostname, agent.os, agent.arch, agent.version, JSON.stringify(agent.modules), agent.heartbeat_seconds, now);
  return claimed === '1';
}

export type CodeView = Omit<EnrollCodeRow, 'code_hash' | 'config'>;

export const listCodes = (db: D1Database, tenantId: string | undefined) => runIoJson<CodeView[]>(db, 'listCodes', tenantId);

export const revokeCode = async (db: D1Database, id: string, now: number) => (await runIo(db, 'revokeCode', id, now)) === '1';
