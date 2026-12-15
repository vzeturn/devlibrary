import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import legacy from './golden/benchLegacyBody.json';
import { hubUrls } from '../src/domain/hubUrls';
import { call } from '../src/wasm/hubCore';

// Digest captured from LEGACY_BODY in the TypeScript at 8c53f504 (before the Rust port), not from Rust.
it('legacy bench body is byte-identical to the pre-port TypeScript', () => {
  const s = call('script', 'bench_legacy');
  expect(`${createHash('sha256').update(s).digest('hex')}:${s.length}`).toBe(legacy.bench_legacy);
});

it('a missing script template throws instead of answering an empty body', () => {
  expect(() => call('script', 'no-such-template')).toThrow(/no script template/);
});

it('the production HUB_URLS value parses as the old TypeScript did', () => {
  expect(hubUrls('https://agent.pms.id.vn,https://agent-hub.vutq-sense.workers.dev')).toEqual([
    'https://agent.pms.id.vn',
    'https://agent-hub.vutq-sense.workers.dev',
  ]);
});
