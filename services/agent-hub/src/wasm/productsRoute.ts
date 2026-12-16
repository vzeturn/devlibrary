import { HttpError } from '../lib/http';
import { callPacked } from './hubCore';
import type { ContentfulStatusCode } from 'hono/utils/http-status';

/**
 * The decisions of the products, bench and deploy routes (crates/dl-hub-core `products_route`): one wasm call each,
 * validation (the old zod schemas, byte for byte) included. An "E" answer is the old HttpError.
 */
export interface CodeBody {
  external_id: string;
  name: string;
  site_id: string;
  ttl_seconds: number;
  demo: boolean;
}

/** A Response the op built: status, header pairs and, when it has one, the body. */
export interface Reply {
  status: ContentfulStatusCode;
  headers: Record<string, string>;
  body: string | null;
}

/** The tag, its tab fields and the text after the first newline (null when there is none). */
function open(op: string, ...parts: string[]): { tag: string; f: string[]; body: string | null } {
  const out = callPacked('products', [op, ...parts]);
  const nl = out.indexOf('\n');
  const [tag = '', ...f] = (nl < 0 ? out : out.slice(0, nl)).split('\t');
  if (tag === 'E') throw new HttpError(Number(f[0]) as ContentfulStatusCode, f[1] ?? '', JSON.parse(f[2] ?? '{}') as Record<string, unknown>);
  if (tag !== (op === 'bench' || op === 'deploy' ? 'W' : 'V')) throw new Error(`hub-core: products route undecided (${tag})`);
  return { tag, f, body: nl < 0 ? null : out.slice(nl + 1) };
}

/** `POST /products/:product/enroll-codes`: the validated body (the product name is checked too). */
export function decideEnroll(product: string, text: string): CodeBody {
  return JSON.parse(open('enroll', product, text).body ?? '') as CodeBody;
}

/** `POST /deploy/status`: the validated code. */
export function decideStatus(text: string): string {
  return open('status', text).body ?? '';
}

function reply(a: ReturnType<typeof open>): Reply {
  const [status = '', ...kv] = a.f;
  const headers: Record<string, string> = {};
  for (let i = 0; i + 1 < kv.length; i += 2) headers[kv[i] as string] = kv[i + 1] as string;
  return { status: Number(status) as ContentfulStatusCode, headers, body: a.body };
}

/** `GET /bench/:token`: the headers, and the fixed miss text when `found` is false (otherwise the body is the script). */
export function decideBench(found: boolean): Reply {
  return reply(open('bench', found ? '1' : '0'));
}

/** `GET /deploy`: the status, the headers (the CSP holds the nonce) and the page; `host` is what only the host owns. */
export function decideDeploy(nonce: string, host: string[]): Reply {
  return reply(open('deploy', nonce, ...host));
}
