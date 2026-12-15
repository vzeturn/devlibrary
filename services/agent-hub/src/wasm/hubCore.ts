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
  const frame = new Uint8Array([...te.encode(`${parts.map((p) => p.length).join(',')}\n`), ...parts.flatMap((p) => [...p])]);
  const ptr = x.dl_alloc(frame.length);
  try {
    new Uint8Array(x.memory.buffer, ptr, frame.length).set(frame);
    const n = x.dl_call(OPS.indexOf(op), ptr, frame.length);
    return td.decode(new Uint8Array(x.memory.buffer, x.dl_result(), n));
  } finally {
    x.dl_free(ptr, frame.length);
  }
}
