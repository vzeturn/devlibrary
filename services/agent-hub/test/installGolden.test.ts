import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import golden from './golden/installScripts.json';
import { installScript, legacyScript } from '../src/install/script';
import { legacyInstallScript } from '../src/install/legacyScript';

// RT-3590: the installer templates moved to Rust; digests were captured from the TypeScript they replaced.
const digest = (s: string) => `${createHash('sha256').update(s).digest('hex')}:${s.length}`;

describe('installer scripts are byte-identical to the TypeScript originals', () => {
  it('matches every captured digest', () => {
    const got: Record<string, string> = {};
    for (const o of ['https://hub.test', 'http://localhost:8787/x'])
      for (const hubs of [[], ['https://a.test', 'https://b.test/p']])
        for (const arr of [undefined, 'Write-Host "__HUB__ __HUBS__"']) {
          const k = [o, hubs.join('|'), arr ? 'custom' : 'default'].join(' ');
          got['install ' + k] = digest(installScript(o, hubs, arr));
          got['legacyInstall ' + k] = digest(legacyInstallScript(o, hubs, arr ?? 'ARR'));
          if (!arr) got['legacy ' + k] = digest(legacyScript(o, hubs));
        }
    expect(got).toEqual(golden);
  });
});
