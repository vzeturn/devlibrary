// Loader for crates/dl-hub-core (RT-3566): plain C ABI, numbers plus UTF-8 / f64 buffers in wasm memory.
// Rebuild the committed .wasm with scripts/build-wasm.sh. wrangler bundles the import as a compiled module.
import wasmModule from './dl_hub_core.wasm';
import type { Bump, RampStep } from '../domain/lanes';

interface Exports {
  memory: WebAssembly.Memory;
  dl_alloc(len: number): number;
  dl_free(ptr: number, len: number): void;
  dl_rollout_bucket(ptr: number, len: number): number;
  dl_in_rollout(ptr: number, len: number, percent: number): number;
  dl_parse_ramp(ptr: number, len: number, out: number, cap: number): number;
  dl_offered_percent(bump: number, ramp: number, count: number, elapsed: number, ceiling: number): number;
  dl_bump_of(hasCur: number, a: number, aLen: number, b: number, bLen: number): number;
  dl_compare_versions(a: number, aLen: number, b: number, bLen: number): number;
}

const x = new WebAssembly.Instance(wasmModule, {}).exports as unknown as Exports;
const enc = new TextEncoder();
const STEP_BYTES = 16;
const BUMPS: readonly Bump[] = ['major', 'minor', 'patch', 'initial'];

/** Copies `bytes` into wasm memory, runs `fn`, frees. */
function withBuf<T>(bytes: Uint8Array, fn: (ptr: number, len: number) => T): T {
  const ptr = x.dl_alloc(bytes.length);
  try {
    new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
    return fn(ptr, bytes.length);
  } finally {
    x.dl_free(ptr, bytes.length);
  }
}
const withStr = <T>(s: string, fn: (ptr: number, len: number) => T): T => withBuf(enc.encode(s), fn);

function withRamp<T>(steps: ReadonlyArray<RampStep>, fn: (ptr: number, count: number) => T): T {
  const bytes = new Uint8Array(steps.length * STEP_BYTES);
  const dv = new DataView(bytes.buffer);
  steps.forEach((s, i) => {
    dv.setFloat64(i * STEP_BYTES, s.afterHours, true);
    dv.setFloat64(i * STEP_BYTES + 8, s.percent, true);
  });
  return withBuf(bytes, (ptr) => fn(ptr, steps.length));
}

export const hubCore = {
  rolloutBucket: (agentId: string, product: string, version: string): number =>
    withStr(`${agentId}|${product}|${version}`, (p, l) => x.dl_rollout_bucket(p, l)),

  inRollout: (agentId: string, product: string, version: string, percent: number): boolean =>
    withStr(`${agentId}|${product}|${version}`, (p, l) => x.dl_in_rollout(p, l, percent)) === 1,

  parseRamp(text: string): RampStep[] {
    const cap = Math.max(3, Math.floor(text.length / 3) + 1);
    const out = x.dl_alloc(cap * STEP_BYTES);
    try {
      const n = withStr(text, (p, l) => x.dl_parse_ramp(p, l, out, cap));
      const dv = new DataView(x.memory.buffer, out, cap * STEP_BYTES);
      return Array.from({ length: n }, (_, i) => ({ afterHours: dv.getFloat64(i * STEP_BYTES, true), percent: dv.getFloat64(i * STEP_BYTES + 8, true) }));
    } finally {
      x.dl_free(out, cap * STEP_BYTES);
    }
  },

  /** NaN for a major (callers answer `null` for it before getting here). */
  offeredPercent: (bump: Bump, ramp: ReadonlyArray<RampStep>, elapsed: number, ceiling: number): number =>
    withRamp(ramp, (p, n) => x.dl_offered_percent(BUMPS.indexOf(bump), p, n, elapsed, ceiling)),

  bumpOf: (current: string | null, next: string): Bump =>
    withStr(current ?? '', (a, aLen) => withStr(next, (b, bLen) => BUMPS[x.dl_bump_of(current === null ? 0 : 1, a, aLen, b, bLen)] ?? 'initial')),

  compareVersions: (a: string, b: string): number =>
    withStr(a, (pa, la) => withStr(b, (pb, lb) => x.dl_compare_versions(pa, la, pb, lb))),
};
