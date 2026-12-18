// Kill switch (PROTOCOL §5.3): pause a release, hold a tenant or one site.
import type { AgentRow, Env } from '../env';
import { getPause, isHeld, listHolds, type HoldRow, type PauseRow } from '../repo/holds';
import { runIo, runIoJson } from '../wasm/hubCore';

/** How long after delivery an `update_now` keeps the manifest open to a held agent. */
export const UPDATE_NOW_WINDOW_SECONDS = 600;

// Multi-step io ops in crates/dl-hub-core/src/host_io/svc.rs (RT-3590 slice 18).
export const pauseRelease = (env: Env, product: string, version: string, reason: string | undefined, now: number) => runIoJson<PauseRow>(env.DB, 'pauseRelease', product, version, reason, now);

export const resumeRelease = (env: Env, product: string, version: string) => runIo(env.DB, 'resumeRelease', product, version).then(() => undefined);

export const releasePause = (env: Env, product: string, version: string): Promise<PauseRow | null> => getPause(env.DB, product, version);

export interface HoldTarget {
  site_id?: string | undefined;
  product?: string | undefined;
  reason?: string | undefined;
}

export const holdTenant = (env: Env, tenantId: string, t: HoldTarget, now: number) => runIoJson<HoldRow>(env.DB, 'holdTenant', tenantId, t.site_id, t.product, t.reason, now);

export const releaseHold = (env: Env, tenantId: string, t: HoldTarget) => runIo(env.DB, 'releaseHold', tenantId, t.site_id, t.product).then(() => undefined);

export const holdsView = (env: Env, tenantId?: string): Promise<HoldRow[]> => listHolds(env.DB, tenantId);

export const agentHeld = (env: Env, agent: AgentRow, product: string): Promise<boolean> =>
  isHeld(env.DB, agent.tenant_id, agent.site_id, product);

/** An `update_now` handed to the agent and not yet answered: the operator's override of a hold. */
export async function updateNowActive(env: Env, agentId: string, now: number): Promise<boolean> {
  const row = await env.DB
    .prepare(
      `SELECT 1 AS ok FROM commands WHERE agent_id = ?1 AND kind = 'update_now'
       AND delivered_at IS NOT NULL AND delivered_at >= ?2 AND result_at IS NULL LIMIT 1`,
    )
    .bind(agentId, now - UPDATE_NOW_WINDOW_SECONDS)
    .first<{ ok: number }>();
  return row !== null;
}
