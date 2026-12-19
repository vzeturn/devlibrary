import type { AgentRow, Env } from '../env';
import type { AttachBody } from '../domain/schemas';
import { sha256Hex } from '../lib/crypto';
import { HttpError, logError } from '../lib/http';
import { runIo } from '../wasm/hubCore';
import { finishAudit, insertAudit } from '../repo/audit';
import type { ConfigView } from './config';
import { normaliseCode } from './enroll';

/** What `POST /v1/attach` answers (PROTOCOL.md §2). */
export interface AttachAnswer {
  /** The agent's config after the merge (unchanged version when nothing changed). */
  config: ConfigView;
  /** The module sections the code carried (`modules.<name>`), e.g. `["pda-sync"]`. */
  attached: string[];
}

type Json = Record<string, unknown>;

function isObject(v: unknown): v is Json {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** `patch` over `base`: objects merge key by key, anything else in `patch` replaces. */
export function deepMerge(base: unknown, patch: Json): Json {
  const out: Json = isObject(base) ? { ...base } : {};
  for (const [k, v] of Object.entries(patch)) {
    if (k === '__proto__') continue;
    out[k] = isObject(v) ? deepMerge(out[k], v) : v;
  }
  return out;
}

/**
 * The config body with the code's module sections merged in: `modules.<x>` keys the code sets
 * win, other modules and every other top-level key of `body` stay as they are.
 */
export function mergeModules(body: unknown, modules: Json): Json {
  const out: Json = isObject(body) ? { ...body } : {};
  out.modules = deepMerge(out.modules, modules);
  return out;
}

interface Prepared {
  code: { id: string; minted_by: string | null };
  claim: boolean;
  modules: Json;
  attached: string[];
  unreadable: boolean;
}

/**
 * Attaches the product (module sections) of a one-time code to an enrolled agent: the code's
 * `modules` are merged into the agent's config (version bumped like an admin config change), a
 * product-minted code records the product link, and the code is marked used, all in one
 * transaction. The agent keeps its identity, tenant and site. The rules (code state, merge, the
 * 3-attempt write) are in the wasm core (`host_io/svc/attach.rs`); the audit row stays here.
 */
export async function attach(env: Env, agent: AgentRow, body: AttachBody, now: number): Promise<AttachAnswer> {
  const hash = await sha256Hex(normaliseCode(body.code));
  const p = JSON.parse(await runIo(env.DB, 'attachPrepare', agent.id, hash, now)) as Prepared;
  if (p.unreadable) logError('enroll_code_config_unreadable', new SyntaxError('enroll code config is not JSON'), { code_id: p.code.id });

  if (p.claim && p.attached.length === 0) throw new HttpError(400, 'code_has_no_modules');

  const auditId = await openAudit(env.DB, agent, p, now);
  try {
    const args = [agent.id, agent.tenant_id, agent.site_id, JSON.stringify(p.code), p.claim ? '1' : '0', JSON.stringify(p.modules), now];
    const done = JSON.parse(await runIo(env.DB, 'attachCommit', ...args)) as { version: number; body: unknown };
    await closeAudit(env.DB, auditId, 200, null);
    return { config: { version: done.version, body: done.body } as ConfigView, attached: p.attached };
  } catch (err) {
    await closeAudit(env.DB, auditId, err instanceof HttpError ? err.status : 500, err instanceof Error ? err.message : String(err));
    throw err;
  }
}

/** The audit row (`admin_audit`, actor `agent:<id>`), written before the change; no change goes unrecorded. */
async function openAudit(db: D1Database, agent: AgentRow, p: Prepared, now: number): Promise<number> {
  try {
    return await insertAudit(db, {
      at: now,
      actor: `agent:${agent.id}`,
      method: 'POST',
      path: '/v1/attach',
      body: JSON.stringify({ code_id: p.code.id, minted_by: p.code.minted_by, attached: p.attached }),
    });
  } catch (err) {
    logError('attach_audit_write_failed', err, { agent_id: agent.id });
    throw new HttpError(503, 'audit_unavailable');
  }
}

async function closeAudit(db: D1Database, id: number, status: number, error: string | null): Promise<void> {
  await finishAudit(db, id, status, error).catch((e: unknown) => logError('attach_audit_finish_failed', e, { id, status }));
}
