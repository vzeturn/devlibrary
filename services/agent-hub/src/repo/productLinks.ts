import { runIo, runIoJson } from '../wasm/hubCore';

/** Which agent serves a product's tenant (migration 0008, RT-0298). */
export interface ProductLinkRow {
  product: string;
  external_id: string;
  tenant_id: string;
  agent_id: string;
  site_id: string | null;
  created_at: number;
}

export interface ProductLinkFilter {
  tenantId?: string | undefined;
  agentId?: string | undefined;
}

// The SQL lives in crates/dl-hub-core/src/host_io/product_links.rs (RT-3590 slice 17).
export const listProductLinks = (db: D1Database, f: ProductLinkFilter = {}) => runIoJson<ProductLinkRow[]>(db, 'listProductLinks', f.tenantId, f.agentId);

export interface AttachWrite {
  codeId: string;
  agentId: string;
  /** Claim the unused code for the agent (false: the agent already holds it). */
  claim: boolean;
  /** Config version read before the merge; the write only lands when it is still current. */
  expectedVersion: number;
  /** The merged config body (JSON), or null when the merge changed nothing. */
  body: string | null;
  link: Omit<ProductLinkRow, 'agent_id' | 'created_at'> | null;
  now: number;
}

/** `ok` false: the code or the config moved meanwhile (read again and retry). */
export interface AttachWritten {
  ok: boolean;
  /** The new config version when a body was written. */
  version: number | null;
}

/**
 * Claims the code (when `claim`), writes the merged config and records the product link in one
 * transaction. The claim only succeeds while the code is unused and the agent's config is still
 * at `expectedVersion`, so two attaches with one code cannot both win and a config changed in
 * between is never overwritten; the config write itself is guarded by the version too. The
 * config and link statements run only while the agent holds the code.
 */
export async function writeAttach(db: D1Database, w: AttachWrite): Promise<AttachWritten> {
  if (!w.claim && w.body === null && !w.link) return { ok: true, version: null };
  const results = await runIoJson<unknown[]>(
    db,
    'writeAttach',
    w.codeId,
    w.agentId,
    w.claim ? '1' : '0',
    w.expectedVersion,
    w.body,
    w.link?.product ?? null,
    w.link?.external_id,
    w.link?.tenant_id,
    w.link?.site_id ?? null,
    w.now,
  );
  // statement results in order: the claim (changed rows), the config write (rows), the link (changed rows)
  const configAt = w.body === null ? -1 : w.claim ? 1 : 0;
  const version = configAt >= 0 ? ((results[configAt] as { version: number }[])[0]?.version ?? null) : null;
  if (w.claim) return { ok: results[0] === 1, version };
  return { ok: w.body === null || version !== null, version };
}

/**
 * Records (or moves) the link of a product tenant to an agent, outside an attach code (remote attach).
 * With `replaceOthers` (re-enrol onto a new tenant) the agent's other links of the same product go in the
 * same batch, so the old tenant link does not linger.
 */
export const upsertProductLink = (db: D1Database, l: Omit<ProductLinkRow, 'created_at'>, now: number, replaceOthers = false) =>
  runIo(db, 'upsertProductLink', l.product, l.external_id, l.tenant_id, l.agent_id, l.site_id, now, replaceOthers ? '1' : '0').then(() => undefined);
