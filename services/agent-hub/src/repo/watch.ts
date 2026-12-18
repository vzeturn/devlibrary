import { runIo, runIoJson } from '../wasm/hubCore';
import type { WatchAgent } from '../domain/watch';

export const ANY_SITE = '*';

export interface SiteCanaryRow {
  tenant_id: string;
  site_id: string;
  created_at: number;
}

export interface WatchRow {
  verdict: 'good' | 'bad';
  reasons: string;
  decided_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/watch.rs (RT-3590 slice 17).
export const addSiteCanary = (db: D1Database, tenantId: string, siteId: string, now: number) => runIo(db, 'addSiteCanary', tenantId, siteId, now).then(() => undefined);

export const removeSiteCanary = async (db: D1Database, tenantId: string, siteId: string) => (await runIo(db, 'removeSiteCanary', tenantId, siteId)) === '1';

export const listSiteCanaries = (db: D1Database) => runIoJson<SiteCanaryRow[]>(db, 'listSiteCanaries');

/** When the lane started: promotions before it were never watched and are not judged later. */
export async function laneStartedAt(db: D1Database): Promise<number | null> {
  return (await runIoJson<{ at: number | null } | null>(db, 'laneStartedAt'))?.at ?? null;
}

export const isSiteCanary = async (db: D1Database, tenantId: string, siteId: string) => (await runIo(db, 'isSiteCanary', tenantId, siteId, ANY_SITE)) === '1';

export const getWatch = (db: D1Database, product: string, version: string, promotedAt: number) => runIoJson<WatchRow | null>(db, 'getWatch', product, version, promotedAt);

/** Stores the verdict once: the first writer wins, so concurrent heartbeats agree. */
export const putWatch = (db: D1Database, product: string, version: string, promotedAt: number, verdict: 'good' | 'bad', reasons: string[], now: number) =>
  runIo(db, 'putWatch', product, version, promotedAt, verdict, JSON.stringify(reasons), now).then(() => undefined);

/** Agents of site-canary sites for the product, with the facts the watch judges. */
export async function watchAgents(db: D1Database, product: string, version: string, now: number): Promise<WatchAgent[]> {
  const [agents, modules] = await runIoJson<[Record<string, unknown>[], Record<string, unknown>[]]>(db, 'watchAgents', product, version);
  const byAgent = new Map<string, { name: string; state: string }[]>();
  for (const m of modules) {
    const id = String(m.agent_id);
    byAgent.set(id, [...(byAgent.get(id) ?? []), { name: String(m.name), state: String(m.state) }]);
  }
  return agents.map((a) => ({
    agent_id: String(a.agent_id),
    silent_seconds: a.beat == null ? Number.MAX_SAFE_INTEGER : Math.max(0, now - Number(a.beat)),
    on_version: a.current_version === version,
    rolled_back: Number(a.rolled_back) === 1,
    selftest_failures: Number(a.fails ?? 0),
    modules: byAgent.get(String(a.agent_id)) ?? [],
  }));
}

/** A newer promotion of the product was pulled back: this release is the fallback being served, not under watch. */
export const newerPulledBack = async (db: D1Database, product: string, version: string, promotedAt: number) => (await runIo(db, 'newerPulledBack', product, version, promotedAt)) === '1';

/** Forgets the verdicts of a release, so resuming a pulled-back release lets the lane judge it again. */
export const clearWatch = (db: D1Database, product: string, version: string) => runIo(db, 'clearWatch', product, version).then(() => undefined);
