// RT-3566: golden cases generated once from the original TypeScript (seeded, 1200+ per function) against the Rust/wasm port.
import { expect, it } from 'vitest';
import { bumpOf, inRollout, offeredPercent, parseRamp, rampPercent, rolloutBucket } from '../src/domain/lanes';
import golden from './fixtures/hub-core-golden.json';
import { compareVersions } from '../src/domain/version';

type Rows = any[][];
const g: Record<'compareVersions' | 'bumpOf' | 'parseRamp' | 'offered' | 'bucket', Rows> = golden;
const dec = (x: number | string): number => Number(x);
const mismatches = (rows: Rows, bad: (r: any[]) => boolean): number => (rows.length >= 1200 ? rows.filter(bad).length : -1);

it('compareVersions and bumpOf match the golden cases', () => {
  expect(mismatches(g.compareVersions, ([a, b, e]) => compareVersions(a, b) !== e)).toBe(0);
  expect(mismatches(g.bumpOf, ([c, n, e]) => bumpOf(c, n) !== e)).toBe(0);
});

it('parseRamp, offeredPercent and rampPercent match the golden cases', () => {
  expect(mismatches(g.parseRamp, ([t, e]) => JSON.stringify(parseRamp(t ?? undefined)) !== JSON.stringify(e))).toBe(0);
  const off = ([b, ramp, e, c, o, r]: any[]) => {
    const got = offeredPercent(b, ramp, dec(e), dec(c));
    return (o === null ? got !== null : !Object.is(got, dec(o))) || !Object.is(rampPercent(ramp, dec(e)), dec(r));
  };
  expect(mismatches(g.offered, off)).toBe(0);
});

it('rolloutBucket and inRollout match the golden cases', () => {
  expect(rolloutBucket('agent-1', 'dl-agent', '1.4.0')).toBe(14);
  expect(mismatches(g.bucket, ([id, p, v, pc, b, i]) => rolloutBucket(id, p, v) !== b || inRollout(id, p, v, dec(pc)) !== i)).toBe(0);
});