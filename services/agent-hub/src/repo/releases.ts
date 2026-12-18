import { runIo, runIoJson } from '../wasm/hubCore';
import type { Channel } from '../env';
import type { GateAgent } from '../domain/gate';
import type { Bump } from '../domain/lanes';

export interface ReleaseRow {
  product: string;
  version: string;
  channel: Channel;
  manifest: string;
  published_at: number;
  created_at: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/releases.rs (RT-3590 slice 17).
export const putRelease = (db: D1Database, r: ReleaseRow) => runIo(db, 'putRelease', r.product, r.version, r.channel, r.manifest, r.published_at, r.created_at).then(() => undefined);

export const getRelease = (db: D1Database, product: string, version: string, channel: Channel) => runIoJson<ReleaseRow | null>(db, 'getRelease', product, version, channel);

/** The payload line's newest release; a stable 2.x+ release (gated) only when `allowGated` (RT-3936 S10). */
export const latestPayloadRelease = (db: D1Database, product: string, channel: Channel, allowGated: boolean) =>
  runIoJson<ReleaseRow | null>(db, 'latestPayloadRelease', product, channel, allowGated ? '1' : '0');
export const latestRelease = (db: D1Database, product: string, channel: Channel) => runIoJson<ReleaseRow | null>(db, 'latestRelease', product, channel);

export type ReleaseListRow = Omit<ReleaseRow, 'manifest'> & { paused: boolean };

export async function listReleases(db: D1Database): Promise<ReleaseListRow[]> {
  const rows = await runIoJson<(Omit<ReleaseListRow, 'paused'> & { paused: number })[]>(db, 'listReleases');
  return rows.map((r) => ({ ...r, paused: Number(r.paused) === 1 }));
}

/** The release before this one: the latest stable published earlier, else the latest earlier canary. */
export async function previousVersion(db: D1Database, product: string, version: string, publishedAt: number): Promise<string | null> {
  return (await runIoJson<{ version: string } | null>(db, 'previousVersion', product, version, publishedAt))?.version ?? null;
}

/** Canary agents that reported the version, with their current module states. */
export async function gateAgents(db: D1Database, product: string, version: string): Promise<GateAgent[]> {
  const [agents, modules] = await runIoJson<[Record<string, unknown>[], Record<string, unknown>[]]>(db, 'gateAgents', product, version);
  const byAgent = new Map<string, { name: string; state: string }[]>();
  for (const m of modules) {
    const id = String(m.agent_id);
    byAgent.set(id, [...(byAgent.get(id) ?? []), { name: String(m.name), state: String(m.state) }]);
  }
  return agents.map((a) => ({
    agent_id: String(a.agent_id),
    first_seen: Number(a.first_seen),
    last_seen: Number(a.last_seen),
    rolled_back: Number(a.rolled_back) === 1,
    on_version: a.current_version === version,
    modules: byAgent.get(String(a.agent_id)) ?? [],
  }));
}

/**
 * Fingerprints recorded for a version. With errorsOnly (the version under test), a fingerprint
 * whose reports all come from revoked agents is left out: a revoked agent cannot block a gate
 * forever (RT-2324). The previous-version baseline (errorsOnly false) keeps every fingerprint.
 * With publishedAt, a fingerprint any agent first saw before the release was published is not new (RT-3249).
 */
export async function fingerprintsFor(db: D1Database, version: string, errorsOnly: boolean, publishedAt?: number): Promise<string[]> {
  const rows = await runIoJson<{ fingerprint: string }[]>(db, 'fingerprintsFor', version, errorsOnly ? '1' : '0', errorsOnly ? (publishedAt ?? null) : null);
  return rows.map((r) => r.fingerprint);
}

export const insertPromotion = (
  db: D1Database,
  p: { id: string; product: string; version: string; forced: boolean; bump: Bump; reason: string | null; checks: string; promoted_at: number },
  stable: ReleaseRow,
) =>
  runIo(db, 'insertPromotion', stable.product, stable.version, stable.manifest, stable.published_at, stable.created_at, p.id, p.product, p.version, p.forced ? 1 : 0, p.reason, p.checks, p.promoted_at, p.bump).then(() => undefined);

export const listPromotions = (db: D1Database, product: string, version: string) => runIoJson<Record<string, unknown>[]>(db, 'listPromotions', product, version);
