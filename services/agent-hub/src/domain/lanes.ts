// Update lanes (PROTOCOL §5.1–5.2, docs/decisions/0001-update-lanes.md) as pure functions:
// how far a stable release moves, which gate it needs and how many stable agents get it now.
// The per-heartbeat decisions (bump, ramp, bucket, rollout test) run in Rust: crates/dl-hub-core (RT-3566).
import { call } from '../wasm/hubCore';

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

const rampText = (ramp: ReadonlyArray<RampStep>): string => ramp.map((s) => `${s.afterHours}:${s.percent}`).join(',');

/** Parses `"hours:percent,…"`; an invalid or empty ramp falls back to {@link DEFAULT_RAMP}. */
export function parseRamp(text: string | undefined): ReadonlyArray<RampStep> {
  const steps = call('ramp', text ?? '');
  // Rust answers "" for the default ramp: callers keep getting the shared constant.
  return steps === '' ? DEFAULT_RAMP : steps.split(',').map((s) => ({ afterHours: Number(s.split(':')[0]), percent: Number(s.split(':')[1]) }));
}

/** The ramp's percent `elapsedSeconds` after promotion (0 before its first step). */
export const rampPercent = (steps: ReadonlyArray<RampStep>, elapsedSeconds: number): number =>
  Number(call('offered', 'minor', rampText(steps), elapsedSeconds, Number.POSITIVE_INFINITY));

/**
 * Share of stable agents offered a promoted release now, capped by the signed manifest's
 * `rollout_percent`; `null` for a major, which only opted-in tenants and sites get.
 */
export function offeredPercent(bump: Bump, ramp: ReadonlyArray<RampStep>, elapsedSeconds: number, ceiling: number): number | null {
  const r = call('offered', bump, rampText(ramp), elapsedSeconds, ceiling);
  return r === '' ? null : Number(r);
}

/** The agent's bucket 0–99 for one release, as dl-agent computes it (`channel.rs` `rollout_bucket`). */
export const rolloutBucket = (agentId: string, product: string, version: string): number => Number(call('bucket', agentId, product, version));

export const inRollout = (agentId: string, product: string, version: string, percent: number): boolean => call('inRollout', agentId, product, version, percent) === '1';

export const bumpOf = (currentStable: string | null, next: string): Bump => call('bump', currentStable === null ? 0 : 1, currentStable ?? '', next) as Bump;
