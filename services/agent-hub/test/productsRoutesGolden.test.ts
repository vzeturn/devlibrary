import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { admin, b64, createCode, createTenant, setNow, T0, testEnv, type TestEnv } from './helpers';

// RT-3590 slice 10: the products, bench and deploy routes moved their decisions to Rust. The goldens were captured
// from the TypeScript they replaced (CAPTURE=1 rewrites them): full status, headers and body of every case.
const DIR = fileURLToPath(import.meta.url).replace(/[^/]*$/, 'golden/');
const GOLDEN = DIR + 'productsRoutes.json';
const BASE = 'https://hub.test';
let env: TestEnv;
let key = '';
let code = '';
let benchToken = '';

const digest = (s: string) => `sha256:${createHash('sha256').update(s).digest('hex')}:${s.length}`;

async function shape(res: Response): Promise<Record<string, unknown>> {
  let text = await res.text();
  const nonce = /nonce-([0-9a-f]{32})/.exec(res.headers.get('content-security-policy') ?? '')?.[1];
  const headers: Record<string, string> = {};
  for (const [k, v] of [...res.headers.entries()].sort()) headers[k] = nonce ? v.split(nonce).join('NONCE') : v;
  if (nonce) text = text.split(nonce).join('NONCE');
  if (code) text = text.split(code).join('CODE');
  text = text.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, 'UUID').replace(/\b[A-Z0-9]{4}(?:-[A-Z0-9]{4}){3}\b/g, 'CODE');
  if (benchToken) text = text.split(benchToken).join('TOKEN');
  return { status: res.status, headers, body: text.length > 1500 ? digest(text) : text };
}

const mint = (product: string, k: string | null, raw: string) =>
  app.request(`${BASE}/products/${product}/enroll-codes`, { method: 'POST', headers: { 'Content-Type': 'application/json', ...(k ? { Authorization: `Bearer ${k}` } : {}) }, body: raw }, env);
const postStatus = (raw: string) => app.request(`${BASE}/deploy/status`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: raw }, env);

const inputs = JSON.parse(readFileSync(DIR + 'productsRoutes.inputs.json', 'utf8')) as { mint: Record<string, string>; status: Record<string, string> };
const bodies = inputs.mint;
const statusBodies = inputs.status;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv({ BENCH_KEY: b64(new Uint8Array(32).fill(7)) });
  const k = await admin(env, 'POST', '/admin/product-keys', { product: 'einvoice', label: 'golden' });
  key = ((await k.json()) as { key: string }).key;
  await createTenant(env, 'acme', true);
  code = await createCode(env, 'acme');
  const b = await admin(env, 'POST', '/admin/bench', { tenant_id: 'bench-demo', site_id: 'test-pc', label: 'golden', steps: [{ setup: 'einvoice-enroll', args: ['--tenant', 'demo'] }], sql_databases: ['SMILE_FO'] });
  benchToken = /\/bench\/([A-Za-z0-9_-]+) \| iex$/.exec(((await b.json()) as { irm: string }).irm)?.[1] ?? '';
  expect(benchToken).not.toBe('');
});
afterEach(() => vi.useRealTimers());

describe('products, bench and deploy routes match the captured TypeScript answers', () => {
  it('answers every case byte for byte', async () => {
    const got: Record<string, unknown> = {};
    for (const [n, raw] of Object.entries(bodies)) got[`mint/${n}`] = await shape(await mint('einvoice', key, raw));
    got['mint/noKey'] = await shape(await mint('einvoice', null, bodies.minimal!));
    got['mint/badKey'] = await shape(await mint('einvoice', 'dlpk_nope', bodies.minimal!));
    got['mint/otherProduct'] = await shape(await mint('arrival', key, bodies.minimal!));
    got['mint/upperProduct'] = await shape(await mint('Einvoice', key, bodies.minimal!));
    got['mint/blankBodyNoKey'] = await shape(await mint('einvoice', null, ''));
    for (const [n, raw] of Object.entries(statusBodies)) got[`status/${n}`] = await shape(await postStatus(raw === '__REAL__' ? JSON.stringify({ code }) : raw));
    const gets: Record<string, string> = {
      'status/GET': `${BASE}/deploy/status`, 'deploy/page': `${BASE}/deploy`, 'deploy/pageSlash': `${BASE}/deploy/`, 'deploy/pageOrigin': 'http://localhost:8787/deploy',
      'bench/ok': `${BASE}/bench/${benchToken}`, 'bench/miss': `${BASE}/bench/nope`, 'bench/missUni': `${BASE}/bench/%E2%82%AC`, 'bench/slash': `${BASE}/bench/`,
    };
    for (const [n, url] of Object.entries(gets)) got[n] = await shape(await app.request(url, {}, env));
    if (process.env.CAPTURE) writeFileSync(GOLDEN, JSON.stringify(got, null, 1) + '\n');
    expect(got).toEqual(JSON.parse(readFileSync(GOLDEN, 'utf8')));
  });
});

// RT-3590 slice 10, ADR 0020: the Rust JSON reader rejects nesting past 1000 levels (invalid_json, 400) where V8
// JSON.parse only fails at an engine stack depth. A deliberate divergence, pinned at the boundary.
describe('JSON nesting limit on POST /deploy/status', () => {
  const nested = (depth: number) => '{"a":' + '['.repeat(depth - 1) + ']'.repeat(depth - 1) + '}';
  it('reads depth 1000 as JSON and depth 1001 as invalid_json', async () => {
    expect(await (await postStatus(nested(1000))).text()).not.toContain('invalid_json');
    const over = await postStatus(nested(1001));
    expect(over.status).toBe(400);
    expect(await over.text()).toContain('invalid_json');
  });
});
