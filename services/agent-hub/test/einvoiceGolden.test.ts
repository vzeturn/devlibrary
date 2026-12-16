import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import golden from './golden/einvoicePilot.json';
import { einvoicePilotScript as pilot } from '../src/install/einvoice';

// RT-3590: digests captured from the TypeScript the Rust template replaced; cold path: median <= 50 us.
it('pilot script is byte-identical and cheap', () => {
  for (const [k, want] of Object.entries(golden)) {
    let got: string;
    try { const s = pilot(JSON.parse(k)); got = createHash('sha256').update(s).digest('hex') + ':' + s.length; } catch (e) { got = 'ERR:' + (e as Error).message; }
    expect(got).toBe(want);
  }
  const p = JSON.parse(Object.keys(golden)[0]!);
  for (let i = 0; i < 2000; i++) pilot(p);
  const t: number[] = [];
  for (let i = 0; i < 301; i++) { const a = performance.now(); pilot(p); t.push(performance.now() - a); }
  t.sort((x, y) => x - y);
  console.log('einvoicePilot median us', (t[150]! * 1000).toFixed(2));
  expect(t[150]! * 1000).toBeLessThanOrEqual(50);
});
