// RT-3590 slice 6: answers captured from the original TypeScript (before the port) must match the wasm exactly.
import { expect, it } from 'vitest';
import { evaluateCanaryHealth } from '../src/domain/canary-health';
import { evaluateGate } from '../src/domain/gate';
import { CANARY_GOLDEN, GATE_GOLDEN } from './gateGolden';

it('evaluateGate matches the TS goldens', () => {
  for (const [i, g] of GATE_GOLDEN.entries()) expect(evaluateGate(g.input), `gate #${i}`).toEqual(g.out);
});

it('evaluateCanaryHealth matches the TS goldens', () => {
  for (const [i, g] of CANARY_GOLDEN.entries()) expect(evaluateCanaryHealth(g.input), `canary #${i}`).toEqual(g.out);
});

// RT-3590 slice 8: a field holding the packed separator takes the framed fallback and must answer the same.
it('an id or fingerprint holding \\x1f answers like the plain one', () => {
  const gate = (fp: string) => evaluateGate({ minAgents: 1, soakHours: 1, agents: [{ agent_id: 'z', first_seen: 0, last_seen: 99999, rolled_back: false, on_version: true, modules: [] }], errorFingerprints: [fp], previousVersion: 'v0', previousFingerprints: [], unreadySites: null, canaryHealth: undefined } as never);
  const a = gate('f\x1f1');
  expect(a.pass).toBe(false);
  expect(JSON.stringify(a).replace('f\\u001f1', 'fX1')).toBe(JSON.stringify(gate('fX1')));
  const canary = (id: string) => evaluateCanaryHealth({ now: 1e6, config: { windowHours: 4, maxMissedBeats: 5, maxErrorsPerHour: 5 }, agents: [{ agent_id: id, installed_at: 0, last_heartbeat: 1e6, heartbeat_seconds: 60, rolled_back: true, selftest: null, error_count: 0 }], previousVersion: 'v0' });
  const c = canary('a\x1fb');
  expect(c.verdict).toBe('rollback');
  expect(JSON.stringify(c).split('a\\u001fb').join('aXb')).toBe(JSON.stringify(canary('aXb')));
});
