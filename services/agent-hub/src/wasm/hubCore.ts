// Loader for crates/dl-hub-core (RT-3566): one call(op, ...args) -> string over wasm memory.
// Rebuild the committed .wasm with npm run build:wasm. wrangler bundles the import as a compiled module.
import wasmModule from './dl_hub_core.wasm';

/** Same order as the op constants in crates/dl-hub-core/src/call.rs. */
const OPS = ['compare', 'bump', 'ramp', 'offered', 'bucket', 'inRollout', 'edge', 'hubUrls', 'script'] as const;

const x = new WebAssembly.Instance(wasmModule, {}).exports as unknown as {
  memory: WebAssembly.Memory;
  dl_alloc(len: number): number;
  dl_free(ptr: number, len: number): void;
  dl_call(op: number, ptr: number, len: number): number;
  dl_result(): number;
};
const te = new TextEncoder();
const td = new TextDecoder();

/** Runs one decision in Rust; arguments travel as length-framed UTF-8 text (`String(arg)`). */
export function call(op: (typeof OPS)[number], ...args: unknown[]): string {
  const parts = args.map((a) => te.encode(String(a)));
  const head = te.encode(`${parts.map((p) => p.length).join(',')}\n`);
  let total = head.length;
  for (const p of parts) total += p.length;
  const ptr = x.dl_alloc(total);
  try {
    // One frame written straight into wasm memory (no per-byte array spread: RT-3590 perf).
    const view = new Uint8Array(x.memory.buffer, ptr, total);
    view.set(head, 0);
    let off = head.length;
    for (const p of parts) { view.set(p, off); off += p.length; }
    const n = x.dl_call(OPS.indexOf(op), ptr, total);
    const out = td.decode(new Uint8Array(x.memory.buffer, x.dl_result(), n));
    // A missing template must be a 500, never an empty 200.
    if (op === 'script' && out === '') throw new Error(`hub-core: no script template "${String(args[0])}"`);
    return out;
  } finally {
    x.dl_free(ptr, total);
  }
}
