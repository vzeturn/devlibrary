// RT-3566 differential test: the Rust/wasm port (src/wasm) against the original TypeScript (test/oracle).
import { describe, expect, it } from 'vitest';
import * as wasm from '../src/domain/lanes';
import { compareVersions as wasmCompare } from '../src/domain/version';
import * as ts from './oracle/lanesOracle';

// mulberry32: seeded, so a failure reproduces.
function rng(seed: number): () => number {
  let a = seed;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const R = rng(3566);
const int = (n: number) => Math.floor(R() * n);
const pick = <T>(xs: readonly T[]): T => xs[int(xs.length)] as T;

const ATOMS = ['0', '1', '2', '9', '10', '99', '1234', '007', ' 4', '-3', '+5', 'x', '', '3a', '99999999999999999999', '9'.repeat(400), '\u00a0 8', '0x1f'];
const PRES = ['', 'rc.1', 'rc', 'a', 'b', 'beta-2', 'rc-1', '\u{1F600}', '\uff5e', 'Z', 'é'];
function version(): string {
  const parts = Array.from({ length: 1 + int(5) }, () => (R() < 0.6 ? String(int(30)) : pick(ATOMS)));
  let v = parts.join('.');
  if (R() < 0.35) v += '-' + pick(PRES) + (R() < 0.15 ? '-' + pick(PRES) : '');
  return v;
}
const IDS = ['agent-1', 'a', '', 'ünï-çode', '\u{1F600}x', 'dl|agent', 'x'.repeat(200)];
const agentId = () => (R() < 0.7 ? `agent-${int(100000)}` : pick(IDS));
const PRODUCTS = ['dl-agent', 'dl-pda', '', 'p|q'];
const STEPS = ['0:10', '24:50', '48:100', '0:100', '1:1', ' 5 : 5', '12345:5', '0:101', '3:', ':3', 'a:b', '', '  ', '0:10:5', '07:08', '\u00a07:9\u2003', '٣:5', '1:2,3'];
function rampText(): string | undefined {
  if (R() < 0.05) return undefined;
  if (R() < 0.45) {
    // plausible: rising hours, rising percents, maybe ending at 100
    let h = 0;
    let p = 0;
    const out: string[] = [];
    for (let i = 0, n = 1 + int(4); i < n; i++) {
      h += int(30) + (i ? 1 : 0);
      p = Math.min(100, p + int(60));
      out.push(`${h}:${p}`);
    }
    if (R() < 0.8) out.push(`${h + 1}:100`);
    return out.join(R() < 0.9 ? ',' : ' , ');
  }
  return Array.from({ length: 1 + int(4) }, () => pick(STEPS)).join(',');
}
const N = 1200;

describe('hub-core wasm vs TypeScript oracle', () => {
  it('compareVersions: existing cases', () => {
    const cases: [string, string][] = [['1.4.0', '1.10.2'], ['1.4', '1.4.0'], ['1.4.0-rc.1', '1.4.0'], ['1.4.0', '1.4.0-rc.1'], ['2.0.0', '1.9.9'], ['1.0.0', '1.0.0'], ['0.9.9', '1.0.0-rc.1'], ['1.4.0-rc-1', '1.4.0-rc-2']];
    for (const [a, b] of cases) expect(wasmCompare(a, b)).toBe(ts.compareVersions(a, b));
  });

  it('lanes.test.ts cases', async () => {
    for (const [c, n] of [[null, '1.0.0'], ['1.3.6', '1.3.7'], ['1.3.6', '1.3.7-rc.1'], ['1.3.6', '1.4.0'], ['1.3.6', '2.0.0']] as const) expect(wasm.bumpOf(c, n)).toBe(ts.bumpOf(c, n));
    for (const t of [undefined, '', '0:10,24:50,48:100', '0:10,24:50', '0:10,0:100', '0:50,24:40,48:100', '0:101', 'a:b', ' 0:20 , 12:100 ']) expect(wasm.parseRamp(t)).toEqual(ts.parseRamp(t));
    const H = 3600;
    for (const b of ['patch', 'minor', 'major', 'initial'] as const)
      for (const [e, c] of [[0, 100], [30 * H, 100], [72 * H, 30], [72 * H, 100]] as const) expect(wasm.offeredPercent(b, ts.DEFAULT_RAMP, e, c)).toEqual(ts.offeredPercent(b, ts.DEFAULT_RAMP, e, c));
    expect(wasm.rolloutBucket('agent-1', 'dl-agent', '1.4.0')).toBe(14);
    expect(wasm.rolloutBucket('agent-1', 'dl-agent', '1.4.0')).toBe(await ts.rolloutBucket('agent-1', 'dl-agent', '1.4.0'));
    for (let i = 0; i < 40; i++) {
      const id = `agent-${i}`;
      expect(wasm.rolloutBucket(id, 'dl-agent', '1.1.0')).toBe(await ts.rolloutBucket(id, 'dl-agent', '1.1.0'));
    }
  });

  it(`compareVersions: ${N} generated pairs`, () => {
    let mismatches = 0;
    for (let i = 0; i < N; i++) {
      const [a, b] = [version(), i % 7 === 0 ? version() : version()];
      if (wasmCompare(a, b) !== ts.compareVersions(a, b)) mismatches++;
      if (wasmCompare(a, a) !== ts.compareVersions(a, a)) mismatches++;
    }
    expect(mismatches).toBe(0);
  });

  it(`bumpOf: ${N} generated pairs`, () => {
    let mismatches = 0;
    for (let i = 0; i < N; i++) {
      const cur = R() < 0.1 ? null : version();
      const next = version();
      if (wasm.bumpOf(cur, next) !== ts.bumpOf(cur, next)) mismatches++;
    }
    expect(mismatches).toBe(0);
  });

  it(`parseRamp: ${N} generated texts`, () => {
    let mismatches = 0;
    for (let i = 0; i < N; i++) {
      const t = rampText();
      if (JSON.stringify(wasm.parseRamp(t)) !== JSON.stringify(ts.parseRamp(t))) mismatches++;
    }
    expect(mismatches).toBe(0);
  });

  it(`offeredPercent + rampPercent: ${N} generated inputs`, () => {
    let mismatches = 0;
    for (let i = 0; i < N; i++) {
      const ramp = ts.parseRamp(rampText());
      const bump = pick(['major', 'minor', 'patch', 'initial'] as const);
      const elapsed = pick([0, -5, 1, 3600, 86400, int(400 * 3600), R() * 1e7, 24 * 3600, 24 * 3600 - 1, Number.NaN]);
      const ceiling = pick([0, 1, 10, 50, 100, int(101), 150, Number.NaN, 33.5]);
      if (wasm.offeredPercent(bump, ramp, elapsed, ceiling) !== ts.offeredPercent(bump, ramp, elapsed, ceiling) && !(Number.isNaN(elapsed) || Number.isNaN(ceiling))) mismatches++;
      const a = wasm.rampPercent(ramp, elapsed);
      const b = ts.rampPercent(ramp, elapsed);
      if (!Object.is(a, b)) mismatches++;
      const x = wasm.offeredPercent(bump, ramp, elapsed, ceiling);
      const y = ts.offeredPercent(bump, ramp, elapsed, ceiling);
      if (!Object.is(x, y)) mismatches++;
    }
    expect(mismatches).toBe(0);
  });

  it(`rolloutBucket + inRollout: ${N} generated inputs`, async () => {
    let mismatches = 0;
    for (let i = 0; i < N; i++) {
      const [id, product, v] = [agentId(), pick(PRODUCTS), version()];
      const percent = pick([0, 1, 10, 50, 99, 100, 101, 1e9, int(101), 14.5, -3, Number.NaN]);
      if (wasm.rolloutBucket(id, product, v) !== (await ts.rolloutBucket(id, product, v))) mismatches++;
      if (wasm.inRollout(id, product, v, percent) !== (await ts.inRollout(id, product, v, percent))) mismatches++;
    }
    expect(mismatches).toBe(0);
  });
});
