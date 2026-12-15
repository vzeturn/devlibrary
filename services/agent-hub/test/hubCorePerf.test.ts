import { expect, it } from 'vitest';
import { installScript } from '../src/install/script';

// RT-3590: the wasm call frame is one buffer, not a byte-by-byte array spread (was 5.9 ms per /install.ps1, old TS 0.29 ms).
it('installScript stays cheap per call', () => {
  for (let i = 0; i < 50; i++) installScript('https://hub.test', ['https://a.test']);
  const n = 300;
  const t0 = performance.now();
  for (let i = 0; i < n; i++) installScript('https://hub.test', ['https://a.test']);
  const ms = (performance.now() - t0) / n;
  console.info(`installScript mean ${ms.toFixed(3)} ms`);
  expect(ms).toBeLessThan(1.5);
});
