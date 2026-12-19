// Loader for crates/dl-hub-core (RT-3566): one call(op, ...args) -> string over wasm memory.
// Rebuild the committed .wasm with npm run build:wasm. wrangler bundles the import as a compiled module.
import type { ContentfulStatusCode } from 'hono/utils/http-status';
import { HttpError } from '../lib/http';
import wasmModule from './dl_hub_core.wasm';

/** Same order as the op constants in crates/dl-hub-core/src/call.rs. */
const OPS = ['compare', 'bump', 'ramp', 'offered', 'bucket', 'inRollout', 'edge', 'hubUrls', 'script', 'benchData', 'gate', 'canary', 'site', 'csr', 'cert', 'offer', 'rollout', 'watch', 'install', 'products', 'demo', 'rtverb', 'rtmcp', 'rtroute', 'io'] as const;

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

interface IoStmt {
  m: 'first' | 'all' | 'run';
  s: string;
  p: (string | number)[];
}

/** One statement through its own D1 call, shaped like a batch entry. */
async function runOne(t: IoStmt, st: D1PreparedStatement): Promise<D1Result> {
  return t.m === 'first' ? ({ results: [await st.first()] } as D1Result) : t.m === 'run' ? st.run() : st.all();
}

/** An op's error: `http:<status>:<code>[:<json extra>]` is the `HttpError` the route maps to that status (the extra object rides along), any other text a plain error. */
function ioError(message: string): Error {
  const m = /^http:(\d{3}):([^:]*)(?::(.*))?$/s.exec(message);
  return m ? new HttpError(Number(m[1]) as ContentfulStatusCode, m[2] as string, m[3] ? (JSON.parse(m[3]) as Record<string, unknown>) : {}) : new Error(message);
}

/**
 * Generic D1 trampoline (RT-3590 slice 15, ADR 0021): op 'io' is a resumable step function in Rust.
 * Each answer is `D\n<response>` (done) or `N\n<json statements>`; run them on D1, append one result text per
 * statement and call again. No per-op code lives here.
 */
export async function runIo(db: D1Database, name: string, ...args: (string | number | null | undefined)[]): Promise<string> {
  const results: string[] = [];
  const sent = args.map((a) => (a === null || a === undefined ? 'z' : `s${a}`)); // typed arguments: `s<text>` or `z` for NULL
  for (;;) {
    const out = call('io', name, sent.length, ...sent, ...results);
    if (out.startsWith('D\n')) return out.slice(2);
    if (out.startsWith('E\n')) throw ioError(out.slice(2));
    if (!out.startsWith('N\n') && !out.startsWith('B\n')) throw new Error(`hub-core: no io op "${name}"`);
    const stmts = JSON.parse(out.slice(2)) as IoStmt[];
    const prepared = stmts.map((t) => db.prepare(t.s).bind(...t.p));
    // `B` is a batch even for none or one statement (an empty one answers one empty result)
    const rs = out[0] === 'N' && prepared.length === 1 ? [await runOne(stmts[0] as IoStmt, prepared[0] as D1PreparedStatement)] : await db.batch(prepared);
    if (!stmts.length) results.push('');
    stmts.forEach((t, i) => results.push(t.m === 'run' ? String((rs[i] as D1Result).meta.changes) : JSON.stringify(t.m === 'all' ? (rs[i] as D1Result).results : ((rs[i] as D1Result).results[0] ?? null))));
  }
}

/** `runIo` for ops that answer JSON text (a row, rows or null). */
export const runIoJson = async <T>(db: D1Database, name: string, ...args: (string | number | null | undefined)[]): Promise<T> => JSON.parse(await runIo(db, name, ...args)) as T;
