import type { AgentRow, Channel, Env } from '../env';
import { evaluateGate, type GateResult } from '../domain/gate';
import { gateRules } from '../domain/lanes';
import { manifest as manifestSchema, RELEASE_KINDS, type Manifest, type ReleaseKind } from '../domain/schemas';
import { compareVersions } from '../domain/version';
import { uuidv7 } from '../lib/crypto';
import { HttpError, parseJson, validate } from '../lib/http';
import {
  fingerprintsFor,
  gateAgents,
  getRelease,
  insertPromotion,
  latestPayloadRelease,
  latestRelease,
  previousVersion,
  putRelease,
} from '../repo/releases';
import { isAllowed } from '../repo/lanes';
import { agentHeld, releasePause, updateNowActive } from './holds';
import { laneConfig, releaseLane, type LaneStatus } from './lanes';
import { requirementOf, siteReadiness } from './sites';

export interface GateStatus extends GateResult {
  product: string;
  version: string;
  previous_version: string | null;
  /** Set by the release's bump (PROTOCOL §5.2). */
  min_agents: number;
  soak_hours: number;
  lane: LaneStatus;
  /** Paused releases are never offered (PROTOCOL §5.3). */
  paused: boolean;
  paused_reason: string | null;
}

export interface PromoteRequest {
  manifest: string;
  force?: boolean;
  reason?: string;
}

/**
 * dl-agent 2.0 (RT-3075): payload, content and launcher releases are separate lines. The payload keeps the
 * product name (1.x agents and manifests are unchanged); the others are stored as `<product>-<kind>`.
 */
export function storageProduct(product: string, kind: ReleaseKind = 'payload'): string {
  return kind === 'payload' ? product : `${product}-${kind}`;
}

export function parseKind(raw: string | undefined): ReleaseKind {
  if (raw === undefined || raw === '') return 'payload';
  if ((RELEASE_KINDS as readonly string[]).includes(raw)) return raw as ReleaseKind;
  throw new HttpError(400, 'unknown_kind', { kind: raw });
}

/** Parses and shape-checks a manifest, requiring it to name this product, version and channel. */
export function checkManifest(text: string, product: string, version: string, channel: Channel): Manifest {
  const m = validate(manifestSchema, parseJson(text));
  if (m.version === version && m.kind && m.kind !== 'payload' && product === storageProduct(m.product, m.kind)) {
    // A non-payload kind is published under its own line, `<product>-<kind>`.
    if (m.channel !== channel) throw new HttpError(400, 'manifest_channel', { expected: channel, got: m.channel });
    return m;
  }
  if (m.product !== product || m.version !== version || (m.kind && m.kind !== 'payload')) {
    throw new HttpError(400, 'manifest_mismatch', { expected: { product, version }, got: { product: m.product, version: m.version } });
  }
  if (m.channel !== channel) throw new HttpError(400, 'manifest_channel', { expected: channel, got: m.channel });
  return m;
}

export async function publishCanary(env: Env, product: string, version: string, text: string, now: number): Promise<Manifest> {
  const m = checkManifest(text, product, version, 'canary');
  await putRelease(env.DB, { product, version, channel: 'canary', manifest: text, published_at: m.published_at, created_at: now });
  return m;
}

/** RT-2129: the last dl-agent signed rel-2026 that also trusts rel-2027; older agents cannot verify anything newer. */
const BRIDGE_VERSION = '1.4.44';

const needsBridge = (agent: AgentRow, product: string): boolean =>
  product === 'dl-agent' && /^\d+\.\d+/.test(agent.version) && compareVersions(agent.version, BRIDGE_VERSION) < 0;

async function bridgeRelease(env: Env, product: string, channel: Channel) {
  if (await releasePause(env, product, BRIDGE_VERSION)) return null;
  return getRelease(env.DB, product, BRIDGE_VERSION, channel);
}

/** The manifest text exactly as published; the signature covers the agent's canonical form of it. */
/**
 * RT-3936 S10: a stable 2.x+ payload is gated. It is served to an agent whose channel_override is canary, or whose tenant/site
 * is opted into that major's lane (the same `isAllowed` the heartbeat lane uses); everyone else gets the newest 1.x stable.
 */
async function payloadRelease(env: Env, product: string, channel: Channel, agent?: AgentRow) {
  if (agent?.channel_override === 'canary') return latestPayloadRelease(env.DB, product, channel, true);
  const open = await latestPayloadRelease(env.DB, product, channel, false);
  if (!agent || channel !== 'stable') return open;
  const newest = await latestPayloadRelease(env.DB, product, channel, true);
  if (newest && newest.version !== open?.version && (await isAllowed(env.DB, product, newest.version, agent.tenant_id, agent.site_id))) return newest;
  return open;
}

export async function manifestText(env: Env, product: string, channel: Channel, agent?: AgentRow, now = 0, kind: ReleaseKind = 'payload'): Promise<string> {
  if (kind !== 'payload') {
    const line = storageProduct(product, kind);
    if (agent && (await agentHeld(env, agent, line)) && !(await updateNowActive(env, agent.id, now))) throw new HttpError(404, 'no_release');
    const row = await latestRelease(env.DB, line, channel);
    if (!row) throw new HttpError(404, 'no_release');
    return row.manifest;
  }
  if (agent && (await agentHeld(env, agent, product)) && !(await updateNowActive(env, agent.id, now))) {
    throw new HttpError(404, 'no_release');
  }
  const row = agent && needsBridge(agent, product) ? await bridgeRelease(env, product, channel) : await payloadRelease(env, product, channel, agent);
  if (!row) throw new HttpError(404, 'no_release');
  return row.manifest;
}

export async function gateStatus(env: Env, product: string, version: string, now: number): Promise<GateStatus> {
  const canary = await getRelease(env.DB, product, version, 'canary');
  if (!canary) throw new HttpError(404, 'release_not_found');
  const lane = await releaseLane(env, product, version, now);
  const { minAgents, soakHours } = gateRules(laneConfig(env), lane.bump);
  const previous = await previousVersion(env.DB, product, version, canary.published_at);
  const [agents, errorFingerprints, previousFingerprints] = await Promise.all([
    gateAgents(env.DB, product, version),
    fingerprintsFor(env.DB, version, true, canary.published_at),
    previous ? fingerprintsFor(env.DB, previous, false) : Promise.resolve([]),
  ]);
  const requirement = await requirementOf(env, product);
  const live = agents.filter((a) => a.on_version && !a.rolled_back).map((a) => a.agent_id);
  const unreadySites = requirement
    ? (await siteReadiness(env, requirement, { agentIds: live }, now))
        .filter((s) => !s.eligible)
        .map((s) => ({ agent_id: s.agent_id, reasons: s.reasons.map((r) => r.detail) }))
    : null;
  const pause = await releasePause(env, product, version);
  const result = evaluateGate({
    minAgents,
    soakHours,
    agents,
    errorFingerprints,
    previousVersion: previous,
    previousFingerprints,
    unreadySites,
  });
  return { product, version, previous_version: previous, min_agents: minAgents, soak_hours: soakHours, lane, paused: pause !== null, paused_reason: pause?.reason ?? null, ...result };
}

export interface PromoteAnswer {
  promoted: true;
  forced: boolean;
  gate: GateStatus;
}

/**
 * Targets whose stable artifact is not the one the canary soaked (url, sha256 and size). A
 * stable manifest signed from another build of the same version fails every agent's integrity
 * check (RT-1315), so it is refused even when the promotion is forced.
 */
export function artifactsDiffer(canary: Manifest, stable: Manifest): string[] {
  const key = (a: Manifest['artifacts'][number]): string => `${a.url}|${a.sha256.toLowerCase()}|${a.size}`;
  const soaked = new Map(canary.artifacts.map((a) => [a.target, key(a)]));
  const differ = stable.artifacts.filter((a) => soaked.get(a.target) !== key(a)).map((a) => a.target);
  const missing = canary.artifacts.filter((a) => !stable.artifacts.some((s) => s.target === a.target)).map((a) => a.target);
  return [...differ, ...missing];
}

export async function promote(env: Env, product: string, version: string, req: PromoteRequest, now: number): Promise<PromoteAnswer> {
  const stable = checkManifest(req.manifest, product, version, 'stable');
  const canaryRow = await getRelease(env.DB, product, version, 'canary');
  if (canaryRow) {
    const differ = artifactsDiffer(checkManifest(canaryRow.manifest, product, version, 'canary'), stable);
    if (differ.length > 0) throw new HttpError(409, 'artifacts_differ_from_canary', { targets: differ });
  }
  const gate = await gateStatus(env, product, version, now);
  const forced = !gate.pass;
  if (forced) {
    if (!req.force) throw new HttpError(409, 'gate_failed', { checks: gate.checks.filter((c) => !c.ok) });
    if (!req.reason?.trim()) throw new HttpError(400, 'force_requires_reason');
  }
  await insertPromotion(
    env.DB,
    {
      id: uuidv7(now * 1000),
      product,
      version,
      forced,
      bump: gate.lane.bump,
      reason: req.reason?.trim() || null,
      checks: JSON.stringify(gate.checks),
      promoted_at: now,
    },
    { product, version, channel: 'stable', manifest: req.manifest, published_at: stable.published_at, created_at: now },
  );
  return { promoted: true, forced, gate };
}
