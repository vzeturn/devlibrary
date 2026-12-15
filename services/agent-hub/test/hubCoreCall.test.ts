import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import legacy from './golden/benchLegacyBody.json';
import { call } from '../src/wasm/hubCore';

// Digest from LEGACY_BODY in the TypeScript at 8c53f504 (pre-port), not from Rust.
it('legacy bench body matches the pre-port TypeScript; a missing template throws', () => {
  const s = call('script', 'bench_legacy');
  expect(`${createHash('sha256').update(s).digest('hex')}:${s.length}`).toBe(legacy.bench_legacy);
  expect(() => call('script', 'no-such-template')).toThrow(/no script template/);
});
