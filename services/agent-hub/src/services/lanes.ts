// Update lanes (PROTOCOL §5.1–5.2, docs/decisions/0001-update-lanes.md): canary is the fast
// lane for test machines; stable releases roll out by their semver bump.
import { intVar, type AgentRow, type Channel, type Env } from '../env';
import { bumpOf, parseRamp, type Bump, type LaneConfig, type RampStep } from '../domain/lanes';
import { DEFAULT_CANARY_HEALTH, type CanaryHealthConfig, type CanaryHealthResult, type CanaryVerdict } from '../domain/canary-health';
import { unpack } from '../domain/gate';
import { callPacked } from '../wasm/hubCore';
import type { HeartbeatBody } from '../domain/schemas';
import { addPause, getPause } from '../repo/holds';
import { HttpError, logError } from '../lib/http';
import { addAllow, ALL_SITES, currentStable, isAllowed, latestPromotion, listAllows, removeAllow, type AllowRow } from '../repo/lanes';
import { getRelease, type ReleaseRow } from '../repo/releases';
import { getTenant } from '../repo/tenants';
import { siteCanaryGate } from './watch';

/** Canary heartbeat cadence cap when CANARY_HEARTBEAT_SECONDS is unset. */
export const DEFAULT_CANARY_HEARTBEAT_SECONDS = 15;
/** Cadence of a canary agent on probation, so its commit or rollback shows on the hub at once. */
export const PROBATION_HEARTBEAT_SECONDS = 5;

export function laneConfig(env: Env): LaneConfig {
  return {
    minAgents: intVar(env.GATE_MIN_AGENTS, 1),
    soakHoursPatch: intVar(env.GATE_SOAK_HOURS_PATCH ?? env.GATE_SOAK_HOURS, 2),
    soakHoursMinor: intVar(env.GATE_SOAK_HOURS_MINOR, 24),
    soakHoursMajor: intVar(env.GATE_SOAK_HOURS_MAJOR, 72),
    ramp: parseRamp(env.MINOR_RAMP),
  };
}

/** Heartbeat cadence: canary agents (test machines) beat fast, faster still while on probation. */
export function heartbeatSeconds(env: Env, agent: AgentRow, channel: Channel, hb: HeartbeatBody): number {
  if (channel !== 'canary') return agent.heartbeat_seconds;
  const fast = Math.min(agent.heartbeat_seconds, intVar(env.CANARY_HEARTBEAT_SECONDS, DEFAULT_CANARY_HEARTBEAT_SECONDS));
  return hb.update?.state === 'probation' ? Math.min(fast, PROBATION_HEARTBEAT_SECONDS) : fast;
}

/**
 * Logs how the signed manifest's `rollout_percent` read (decided in Rust, see `lanes.rs`). The text passed the
 * manifest schema when it was stored; should it no longer read, the hub offers the release and leaves the cut to
 * the agent, which applies the same percentage itself.
 */
function logCeiling(row: ReleaseRow, state: string): void {
  const ctx = { product: row.product, version: row.version, channel: row.channel };
  if (state === '1') logError('stored_manifest_unreadable', 'stored manifest is not a JSON object', ctx);
  else if (state === '2') logError('stored_manifest_rollout_invalid', 'rollout_percent is not a number from 0 to 100', ctx);
}

/**
 * Whether a stable agent is offered `release` now: a patch to every agent, a minor to the
 * ramp's cohort (the agent's own rollout bucket), a major only where an admin opted in.
 * Promotions from before the lanes (no bump) behave as a patch, as they did.
 */
export async function stableOffered(env: Env, agent: AgentRow, release: ReleaseRow, now: number): Promise<boolean> {
  const promotion = await latestPromotion(env.DB, release.product, release.version);
  const major = (promotion?.bump ?? 'patch') === 'major';
  const allowed = major && (await isAllowed(env.DB, release.product, release.version, agent.tenant_id, agent.site_id));
  // Site canary lane (RT-1106): the listed sites first, the rest only after a good watch.
  const gate = promotion && !major ? await siteCanaryGate(env, agent, release, promotion.promoted_at, now) : 'open';
  const out = callPacked('offer', [agent.id, release.product, release.version, promotion ? 1 : 0, promotion?.bump ?? '', promotion?.promoted_at ?? 0, now, allowed ? 1 : 0, gate, env.MINOR_RAMP ?? '', release.manifest]);
  logCeiling(release, out.slice(1));
  return out[0] === '1';
}

export interface LaneStatus {
  bump: Bump;
  /** The stable release the bump is measured against. */
  current_stable: string | null;
  promoted_at: number | null;
  /** Share of stable agents offered the release now; null before promotion and for a major. */
  rollout_percent: number | null;
  /** The minor ramp (hours after promotion → percent); null for other bumps. */
  ramp: ReadonlyArray<RampStep> | null;
  /** A major is never offered on its own: only to `allowed` tenants/sites, or by update_now. */
  automatic: boolean;
  allowed: AllowRow[];
}

/** The lane of a release: its bump (as recorded at promotion, else measured now) and rollout. */
export async function releaseLane(env: Env, product: string, version: string, now: number): Promise<LaneStatus> {
  const [promotion, current, stable, allowed] = await Promise.all([
    latestPromotion(env.DB, product, version),
    currentStable(env.DB, product, version),
    getRelease(env.DB, product, version, 'stable'),
    listAllows(env.DB, product, version),
  ]);
  const bump = promotion?.bump ?? bumpOf(current, version);
  const cfg = laneConfig(env);
  const [state, percent = ''] = callPacked('rollout', [bump, promotion?.promoted_at ?? 0, now, promotion && stable ? 1 : 0, env.MINOR_RAMP ?? '', stable?.manifest ?? '']).split(':');
  if (stable) logCeiling(stable, state ?? '0');
  const rollout = percent === '' ? null : Number(percent);
  return {
    bump,
    current_stable: current,
    promoted_at: promotion?.promoted_at ?? null,
    rollout_percent: rollout,
    ramp: bump === 'minor' ? cfg.ramp : null,
    automatic: bump !== 'major',
    allowed,
  };
}

export interface AllowTarget {
  tenant_id: string;
  site_id?: string | undefined;
}

/** Opts a tenant (every site) or one of its sites in to a major release. */
export async function allowRelease(env: Env, product: string, version: string, t: AllowTarget, now: number): Promise<AllowRow> {
  if (!(await getRelease(env.DB, product, version, 'canary'))) throw new HttpError(404, 'release_not_found');
  if (!(await getTenant(env.DB, t.tenant_id))) throw new HttpError(404, 'tenant_not_found');
  const siteId = t.site_id ?? ALL_SITES;
  await addAllow(env.DB, product, version, t.tenant_id, siteId, now);
  return { tenant_id: t.tenant_id, site_id: siteId, created_at: now };
}

/** Canary health settings (RT-1054) as optional env vars, read here so Env stays untouched. */
type HealthEnv = Env & {
  CANARY_HEALTH_WINDOW_HOURS?: string;
  CANARY_MAX_MISSED_BEATS?: string;
  CANARY_MAX_ERRORS_PER_HOUR?: string;
};

export function canaryHealthConfig(env: Env): CanaryHealthConfig {
  const e = env as HealthEnv;
  return {
    windowHours: intVar(e.CANARY_HEALTH_WINDOW_HOURS, DEFAULT_CANARY_HEALTH.windowHours),
    maxMissedBeats: intVar(e.CANARY_MAX_MISSED_BEATS, DEFAULT_CANARY_HEALTH.maxMissedBeats),
    maxErrorsPerHour: intVar(e.CANARY_MAX_ERRORS_PER_HOUR, DEFAULT_CANARY_HEALTH.maxErrorsPerHour),
  };
}

/** Marks the pause an auto-rollback sets, so it stays distinguishable from an operator's pause. */
export const AUTO_ROLLBACK_PREFIX = 'auto-rollback: ';

/** The facts of a canary agent that reported `version`: last heartbeat, the latest selftest uploaded after the install (raw summary), error/critical report occurrences. */
interface WatchedAgent {
  agent_id: string;
  installed_at: number;
  last_heartbeat: number;
  heartbeat_seconds: number;
  rolled_back: boolean;
  selftest_summary: string | null;
  error_count: number;
}

async function canaryHealthAgents(env: Env, product: string, version: string): Promise<WatchedAgent[]> {
  const res = await env.DB
    .prepare(
      `SELECT v.agent_id, v.first_seen AS installed_at, v.rolled_back, a.heartbeat_seconds,
              COALESCE(a.last_seen_at, v.last_seen) AS last_heartbeat,
              (SELECT s.summary_json FROM selftest_runs s
                 WHERE s.agent_id = v.agent_id AND s.agent_version = ?2 AND s.finished_at >= v.first_seen
                 ORDER BY s.received_at DESC, s.id DESC LIMIT 1) AS selftest_summary,
              (SELECT COALESCE(SUM(r.count), 0) FROM reports r
                 WHERE r.agent_id = v.agent_id AND r.agent_version = ?2 AND r.severity IN ('error', 'critical')) AS error_count
       FROM agent_versions v
       JOIN agents a ON a.id = v.agent_id
       JOIN tenants t ON t.id = a.tenant_id
       WHERE v.product = ?1 AND v.version = ?2 AND a.revoked_at IS NULL
         AND COALESCE(a.channel_override, CASE WHEN t.demo = 1 THEN 'canary' ELSE 'stable' END) = 'canary'`,
    )
    .bind(product, version)
    .all<Record<string, unknown>>();
  return res.results.map((r) => ({
    agent_id: String(r.agent_id),
    installed_at: Number(r.installed_at),
    last_heartbeat: Number(r.last_heartbeat),
    heartbeat_seconds: Number(r.heartbeat_seconds),
    rolled_back: Number(r.rolled_back) === 1,
    selftest_summary: r.selftest_summary == null ? null : String(r.selftest_summary),
    error_count: Number(r.error_count),
  }));
}

/**
 * Watches a canary release: evaluates its heartbeat, selftest and error signals and, on bad
 * metrics, rolls the lane back by pausing the release (the canary manifest then serves the
 * previous version, PROTOCOL §5.3). The rollback is sticky: it blocks promotion until an
 * operator resumes the release, even if the signals recover. Pass the result to `evaluateGate`
 * as `canaryHealth` so promotion needs a healthy window.
 */
export async function watchCanary(env: Env, product: string, version: string, previous: string | null, now: number): Promise<CanaryHealthResult> {
  const pause = await getPause(env.DB, product, version);
  const sticky = pause?.reason?.startsWith(AUTO_ROLLBACK_PREFIX) === true;
  const agents = sticky ? [] : await canaryHealthAgents(env, product, version);
  const cfg = canaryHealthConfig(env);
  const a: unknown[] = [now, cfg.windowHours, cfg.maxMissedBeats, cfg.maxErrorsPerHour, previous == null ? 0 : 1, previous ?? '', pause?.reason == null ? 0 : 1, pause?.reason ?? '', agents.length];
  for (const g of agents) a.push(g.agent_id, g.installed_at, g.last_heartbeat, g.heartbeat_seconds, g.rolled_back ? 1 : 0, g.selftest_summary == null ? 0 : 1, g.selftest_summary ?? '', g.error_count);
  const out = callPacked('watch', a);
  if (out[0] === 'E') {
    const id = agents[Number(out.slice(2))]?.agent_id ?? '?';
    if (out[1] === 's') throw new SyntaxError(`selftest summary of agent ${id} is not valid JSON`);
    if (out[1] === 't') throw new TypeError(`selftest summary of agent ${id} is null`);
    throw new Error(`selftest summary of agent ${id} has no fail count`);
  }
  const [verdict, hasRollback, rollbackTo, ...reasons] = unpack(out.slice(1));
  const result: CanaryHealthResult = { verdict: verdict as CanaryVerdict, reasons, rollbackTo: hasRollback === '1' ? (rollbackTo as string) : null, promotable: verdict === 'healthy' };
  if (result.verdict === 'rollback' && !sticky) {
    await addPause(env.DB, product, version, `${AUTO_ROLLBACK_PREFIX}${result.reasons.join('; ')}`, now);
    console.warn(JSON.stringify({ event: 'canary_auto_rollback', product, version, rollback_to: previous, reasons: result.reasons }));
  }
  return result;
}

export async function disallowRelease(env: Env, product: string, version: string, t: AllowTarget): Promise<void> {
  if (!(await removeAllow(env.DB, product, version, t.tenant_id, t.site_id ?? ALL_SITES))) throw new HttpError(404, 'allow_not_found');
}
