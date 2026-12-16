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
