import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import golden from './golden/uninstallScripts.json';
import { uninstallScript } from '../src/install/uninstallScript';

// RT-3590: the uninstaller template moved to Rust; digests were captured from the TypeScript it replaced.
it('uninstaller is byte-identical to the TypeScript original', () => {
  for (const [origin, want] of Object.entries(golden)) {
    const s = uninstallScript(origin);
    expect(`${createHash('sha256').update(s).digest('hex')}:${s.length}`).toBe(want);
  }
  expect(Object.keys(golden).length).toBeGreaterThan(5);
});
