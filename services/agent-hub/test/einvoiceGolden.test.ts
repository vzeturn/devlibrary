import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import golden from './golden/einvoicePilot.json';
import { einvoicePilotScript as pilot } from '../src/install/einvoice';

// Measured (p53, 6 runs): pilot 17-30 us, calib 10-23 us, ratio 1.23-1.87. Old 50 us bound ~ ratio 5 on an unthrottled host. 3.0 leaves 1.6x margin; a 2x pilot slowdown (3.5-3.7) fails.
const RATIO_BOUND = 3;
// RT-3590: digests captured from the TypeScript the Rust template replaced; cold path: the median pilot/calibration ratio is bounded (host-clock independent).
it('pilot script is byte-identical and cheap', () => {
  for (const [k, want] of Object.entries(golden)) {
    let got: string;
    try { const s = pilot(JSON.parse(k)); got = createHash('sha256').update(s).digest('hex') + ':' + s.length; } catch (e) { got = 'ERR:' + (e as Error).message; }
    expect(got).toBe(want);
  }
  const p = JSON.parse(Object.keys(golden)[0]!);
  for (let i = 0; i < 2000; i++) pilot(p);
  // Calibration: fixed pure-JS string/arith workload, interleaved with each pilot sample so host throttling scales both.
  const calib = (): number => { let s = ''; let h = 0; for (let i = 0; i < 300; i++) { s += 'x' + i; h = (h * 31 + s.length) | 0; } return h; };
  for (let i = 0; i < 2000; i++) calib();
  const t: number[] = []; const c: number[] = [];
  for (let i = 0; i < 301; i++) {
    const a = performance.now(); pilot(p); const b = performance.now(); calib(); const d = performance.now();
    t.push(b - a); c.push(d - b);
  }
  t.sort((x, y) => x - y); c.sort((x, y) => x - y);
  const ratio = t[150]! / c[150]!;
  console.log('einvoicePilot median us', (t[150]! * 1000).toFixed(2), 'calib us', (c[150]! * 1000).toFixed(2), 'ratio', ratio.toFixed(3));
  expect(ratio, `pilot ${(t[150]! * 1000).toFixed(2)} us, calib ${(c[150]! * 1000).toFixed(2)} us, ratio ${ratio.toFixed(3)}`).toBeLessThanOrEqual(RATIO_BOUND);
});
