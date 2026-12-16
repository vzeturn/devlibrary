import { callPacked } from '../wasm/hubCore';
import { unpack } from './gate';
// Canary lane health (RT-1054 part C) as a pure function: after a canary site receives a
// release, its heartbeat, selftest and error signals are watched for a window. Bad signals roll
// the lane back to the previous version and block promotion; good signals over the whole
// window allow it. The repo gathers facts, this decides.

export interface CanaryHealthConfig {
  /** Hours every canary agent must stay healthy on the version before promotion is allowed. */
  windowHours: number;
  /** Heartbeat intervals of silence that count as a fault. */
  maxMissedBeats: number;
  /** error/critical reports per hour (since install, hour floor 1) above which the build is bad. */
  maxErrorsPerHour: number;
}

export const DEFAULT_CANARY_HEALTH: CanaryHealthConfig = { windowHours: 4, maxMissedBeats: 5, maxErrorsPerHour: 5 };

export interface CanaryHealthAgent {
  agent_id: string;
  /** First heartbeat that carried the version. */
  installed_at: number;
  /** Latest heartbeat of the agent, any version. */
  last_heartbeat: number;
  heartbeat_seconds: number;
  /** The agent rolled the version back on its own. */
  rolled_back: boolean;
  /** Latest selftest run uploaded after the install; null when none yet. */
  selftest: { fail: number } | null;
  /** error/critical report occurrences on this version. */
  error_count: number;
}

export interface CanaryHealthInput {
  now: number;
  config: CanaryHealthConfig;
  agents: ReadonlyArray<CanaryHealthAgent>;
  /** Version the lane returns to on rollback (null when there is none). */
  previousVersion: string | null;
}

export type CanaryVerdict = 'healthy' | 'rollback' | 'pending';

export interface CanaryHealthResult {
  verdict: CanaryVerdict;
  /** Why the verdict is rollback (faults) or pending (what is still missing). */
  reasons: string[];
  rollbackTo: string | null;
  /** True only when the verdict is healthy. */
  promotable: boolean;
}

/** Runs in Rust (RT-3590 slice 6): faults first (a bad build leaves the lane at once), then the window. */
export function evaluateCanaryHealth(input: CanaryHealthInput): CanaryHealthResult {
  const { now, config, agents } = input;
  const a: unknown[] = [now, config.windowHours, config.maxMissedBeats, config.maxErrorsPerHour, input.previousVersion == null ? 0 : 1, input.previousVersion ?? '', agents.length];
  for (const g of agents) a.push(g.agent_id, g.installed_at, g.last_heartbeat, g.heartbeat_seconds, g.rolled_back ? 1 : 0, g.selftest ? 1 : 0, g.selftest?.fail, g.error_count);
  const [verdict, hasRollback, rollbackTo, ...reasons] = unpack(callPacked('canary', a));
  return { verdict: verdict as CanaryVerdict, reasons, rollbackTo: hasRollback === '1' ? (rollbackTo as string) : null, promotable: verdict === 'healthy' };
}
