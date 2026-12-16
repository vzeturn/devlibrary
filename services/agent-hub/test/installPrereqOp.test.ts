import { describe, expect, it } from 'vitest';
import { decide } from '../src/wasm/installRoute';
import { DOTNET48, SP1_X64 } from '../src/install/prereq';

describe('install prereq op', () => {
  it('the hub-core op names the same Microsoft files as src/install/prereq.ts', () => {
    for (const [which, c] of [['dotnet48', DOTNET48], ['sp1-x64', SP1_X64]] as const) {
      const f = decide(['prereq', which]).f;
      expect(f[0]).toBe(c.url);
      expect(f[1]).toBe(String(c.size));
    }
  });
});
