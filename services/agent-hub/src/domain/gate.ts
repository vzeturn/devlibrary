// Canary gate (PROTOCOL §5) as a pure function: the repo gathers facts, this decides.
import { callPacked } from '../wasm/hubCore';
import type { CanaryHealthResult } from './canary-health';

export type GateCheckName = 'min_agents' | 'soak' | 'modules_running' | 'no_new_errors' | 'no_rollback' | 'site_eligible' | 'canary_health';

export interface GateAgent {
  agent_id: string;
  /** First and last heartbeat that carried the release version. */
  first_seen: number;
  last_seen: number;
  rolled_back: boolean;
  /** The agent's latest heartbeat still runs this version. */
  on_version: boolean;
  modules: ReadonlyArray<{ name: string; state: string }>;
}

export interface GateInput {
  minAgents: number;
  soakHours: number;
  /** Canary agents that reported the release version. */
  agents: ReadonlyArray<GateAgent>;
  /** Fingerprints reported on the release version with severity error or critical. */
  errorFingerprints: ReadonlyArray<string>;
  /** Every fingerprint seen on the previous version (null when there is none). */
  previousVersion: string | null;
  previousFingerprints: ReadonlyArray<string>;
  /**
   * Canary sites that do not meet the product's site requirements (§9.5), each with its
   * reasons; `null` when the product has none. A canary on an unready site proves nothing.
   */
  unreadySites?: ReadonlyArray<{ agent_id: string; reasons: ReadonlyArray<string> }> | null;
  /** Canary health verdict (RT-1054); promotion needs `healthy`. Omitted: the check is not run. */
  canaryHealth?: CanaryHealthResult | undefined;
}

export interface GateCheck {
  name: GateCheckName;
  ok: boolean;
  detail: string;
}

export interface GateResult {
  pass: boolean;
  checks: GateCheck[];
}

/** Splits an answer packed as `utf16len,...\n` then the parts back to back (crates/dl-hub-core/src/health.rs). */
export function unpack(text: string): string[] {
  const nl = text.indexOf('\n');
  const out: string[] = [];
  let at = nl + 1;
  for (const n of text.slice(0, nl).split(',')) {
    out.push(text.slice(at, at + Number(n)));
    at += Number(n);
  }
  return out;
}

/** Runs in Rust (RT-3590 slice 6): one wasm call per evaluation. */
export function evaluateGate(input: GateInput): GateResult {
  const a: unknown[] = [input.minAgents, input.soakHours, input.previousVersion == null ? 0 : 1, input.previousVersion ?? '', input.agents.length];
  for (const g of input.agents) {
    a.push(g.agent_id, g.first_seen, g.last_seen, g.rolled_back ? 1 : 0, g.on_version ? 1 : 0, g.modules.length);
    for (const m of g.modules) a.push(m.name, m.state);
  }
  a.push(input.errorFingerprints.length, ...input.errorFingerprints, input.previousFingerprints.length, ...input.previousFingerprints);
  if (input.unreadySites == null) a.push(0, 0);
  else {
    a.push(1, input.unreadySites.length);
    for (const s of input.unreadySites) a.push(s.agent_id, s.reasons.length, ...s.reasons);
  }
  const h = input.canaryHealth;
  if (h) a.push(1, h.promotable ? 1 : 0, h.verdict, h.reasons.length, ...h.reasons);
  else a.push(0);
  const p = unpack(callPacked('gate', a));
  const checks: GateCheck[] = [];
  for (let i = 1; i < p.length; i += 3) checks.push({ name: p[i] as GateCheckName, ok: p[i + 1] === '1', detail: p[i + 2] as string });
  return { pass: p[0] === '1', checks };
}
