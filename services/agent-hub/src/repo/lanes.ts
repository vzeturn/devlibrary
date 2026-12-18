import type { Bump } from '../domain/lanes';
import { runIo, runIoJson } from '../wasm/hubCore';

/** Site id that covers every site of a tenant in `release_allows`. */
export const ALL_SITES = '*';

export interface PromotionLane {
  /** NULL on promotions made before migration 0005. */
  bump: Bump | null;
  promoted_at: number;
}

export interface AllowRow {
  tenant_id: string;
  site_id: string;
  created_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo16.rs (RT-3590 slice 16).
/** The latest promotion of a release, or null when it was never promoted. */
export const latestPromotion = (db: D1Database, product: string, version: string) => runIoJson<PromotionLane | null>(db, 'latestPromotion', product, version);

/** The newest stable release other than `version`: what a promotion of `version` is measured against. */
export const currentStable = async (db: D1Database, product: string, version: string): Promise<string | null> =>
  (await runIoJson<{ version: string } | null>(db, 'currentStable', product, version))?.version ?? null;

export const addAllow = (db: D1Database, product: string, version: string, tenantId: string, siteId: string, now: number) =>
  runIo(db, 'addAllow', product, version, tenantId, siteId, now).then(() => undefined);

export const removeAllow = async (db: D1Database, product: string, version: string, tenantId: string, siteId: string) =>
  (await runIo(db, 'removeAllow', product, version, tenantId, siteId)) === '1';

export const listAllows = (db: D1Database, product: string, version: string) => runIoJson<AllowRow[]>(db, 'listAllows', product, version);

/** Whether an admin opted this agent's tenant (all sites) or its site in to the release. */
export const isAllowed = async (db: D1Database, product: string, version: string, tenantId: string, siteId: string) =>
  (await runIo(db, 'isAllowed', product, version, tenantId, siteId)) === '1';
