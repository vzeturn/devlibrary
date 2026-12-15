// Update lanes (PROTOCOL §5.1–5.2, docs/decisions/0001-update-lanes.md) as pure functions:
// how far a stable release moves, which gate it needs and how many stable agents get it now.
// The per-heartbeat decisions (bump, ramp, bucket, rollout test) run in Rust: crates/dl-hub-core (RT-3566).
import { hubCore } from '../wasm/hubCore';

/** The semver step from the current stable to a promoted release; `initial` when there is no stable yet. */
export type Bump = 'major' | 'minor' | 'patch' | 'initial';

/** Gate settings that do not depend on the bump. */
export interface LaneConfig {
  minAgents: number;
  soakHoursPatch: number;
  soakHoursMinor: number;
  soakHoursMajor: number;
  ramp: ReadonlyArray<RampStep>;
}

/** From `afterHours` after promotion, `percent` of stable agents are offered a minor release. */
export interface RampStep {
  afterHours: number;
  percent: number;
}

/** A major needs at least this many canary agents whatever GATE_MIN_AGENTS says. */
export const MAJOR_MIN_AGENTS = 2;

export const DEFAULT_RAMP: ReadonlyArray<RampStep> = [
  { afterHours: 0, percent: 10 },
  { afterHours: 24, percent: 50 },
  { afterHours: 48, percent: 100 },
];

export function gateRules(cfg: LaneConfig, bump: Bump): { soakHours: number; minAgents: number } {
  switch (bump) {
    case 'major':
      return { soakHours: cfg.soakHoursMajor, minAgents: Math.max(cfg.minAgents, MAJOR_MIN_AGENTS) };
    case 'minor':
      return { soakHours: cfg.soakHoursMinor, minAgents: cfg.minAgents };
    default:
      return { soakHours: cfg.soakHoursPatch, minAgents: cfg.minAgents };
  }
}

/** Parses `"hours:percent,…"`; an invalid or empty ramp falls back to {@link DEFAULT_RAMP}. */
export function parseRamp(text: string | undefined): ReadonlyArray<RampStep> {
  const steps = hubCore.parseRamp(text ?? '');
  // Keep the old identity contract: the fallback is the shared DEFAULT_RAMP constant.
  const isDefault = steps.length === DEFAULT_RAMP.length && steps.every((s, i) => s.afterHours === DEFAULT_RAMP[i]?.afterHours && s.percent === DEFAULT_RAMP[i]?.percent);
  return isDefault ? DEFAULT_RAMP : steps;
}

/** The ramp's percent `elapsedSeconds` after promotion (0 before its first step). */
export function rampPercent(steps: ReadonlyArray<RampStep>, elapsedSeconds: number): number {
  return hubCore.offeredPercent('minor', steps, elapsedSeconds, Number.POSITIVE_INFINITY);
}

/**
 * Share of stable agents offered a promoted release now, capped by the signed manifest's
 * `rollout_percent`; `null` for a major, which only opted-in tenants and sites get.
 */
export function offeredPercent(bump: Bump, ramp: ReadonlyArray<RampStep>, elapsedSeconds: number, ceiling: number): number | null {
  return bump === 'major' ? null : hubCore.offeredPercent(bump, ramp, elapsedSeconds, ceiling);
}

/**
 * The agent's bucket 0–99 for one release, exactly as dl-agent computes it (`channel.rs`
 * `rollout_bucket`): `sha256(agent_id|product|version)[0..2]` big-endian, mod 100.
 */
export function rolloutBucket(agentId: string, product: string, version: string): number {
  return hubCore.rolloutBucket(agentId, product, version);
}

export function inRollout(agentId: string, product: string, version: string, percent: number): boolean {
  return hubCore.inRollout(agentId, product, version, percent);
}

export function bumpOf(currentStable: string | null, next: string): Bump {
  return hubCore.bumpOf(currentStable, next);
}
