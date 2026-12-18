// Loader for crates/dl-hub-core (RT-3566): one call(op, ...args) -> string over wasm memory.
// Rebuild the committed .wasm with npm run build:wasm. wrangler bundles the import as a compiled module.
import wasmModule from './dl_hub_core.wasm';

/** Same order as the op constants in crates/dl-hub-core/src/call.rs. */
const OPS = ['compare', 'bump', 'ramp', 'offered', 'bucket', 'inRollout', 'edge', 'hubUrls', 'script', 'benchData', 'gate', 'canary', 'site', 'csr', 'cert', 'offer', 'rollout', 'watch', 'install', 'products', 'demo', 'rtverb', 'rtmcp', 'rtroute'] as const;

const x = new WebAssembly.Instance(wasmModule, {}).exports as unknown as {
  memory: WebAssembly.Memory;
  dl_alloc(len: number): number;
  dl_free(ptr: number, len: number): void;
  dl_call(op: number, ptr: number, len: number): number;
  dl_result(): number;
};
const te = new TextEncoder();
const td = new TextDecoder();

let scratch = new Uint8Array(4096);
const lens: number[] = [];

/**
 * Runs an op whose many fields travel as one `\x1f`-joined argument (one encode, no per-field framing);
 * the answer is empty when a field held \x1f (the count disagrees), then the framed form is sent.
 */
export function callPacked(op: (typeof OPS)[number], parts: unknown[]): string {
  const out = call(op, `${parts.length}\x1f${parts.join('\x1f')}`);
  return out === '' ? call(op, ...parts) : out;
}

/** Runs one decision in Rust; arguments travel as length-framed UTF-8 text (`String(arg)`). */
export function call(op: (typeof OPS)[number], ...args: unknown[]): string {
  // Every argument is encoded into one reused buffer (no per-argument allocation), then copied once into wasm memory.
  let need = 0;
  for (const a of args) need += String(a).length * 3;
  if (scratch.length < need) scratch = new Uint8Array(need * 2);
  lens.length = 0;
  let body = 0;
  for (const a of args) {
    const n = te.encodeInto(String(a), scratch.subarray(body)).written;
    lens.push(n);
    body += n;
  }
  const head = te.encode(`${lens.join(',')}\n`);
  const total = head.length + body;
  const ptr = x.dl_alloc(total);
  try {
    // One frame written straight into wasm memory (a per-byte array spread cost 5.3 ms per /install.ps1, RT-3590).
    const view = new Uint8Array(x.memory.buffer, ptr, total);
    view.set(head, 0);
    view.set(scratch.subarray(0, body), head.length);
    const n = x.dl_call(OPS.indexOf(op), ptr, total);
    const out = td.decode(new Uint8Array(x.memory.buffer, x.dl_result(), n));
    if (op === 'script' && !out) throw new Error(`hub-core: no script template "${String(args[0])}"`); // 500, never an empty 200
    return out;
  } finally {
    x.dl_free(ptr, total);
  }
}
