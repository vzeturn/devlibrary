import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { admin, b64, createCode, createTenant, setNow, T0, testEnv, type TestEnv } from './helpers';

// RT-3590 slice 10: the products, bench and deploy routes moved their decisions to Rust. The goldens were captured
// from the TypeScript they replaced (CAPTURE=1 rewrites them): full status, headers and body of every case.
const GOLDEN = new URL('./golden/productsRoutes.json', import.meta.url);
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

const bodies: Record<string, string> = {
  minimal: '{"external_id":"t1","name":"Hotel"}',
  full: '{"external_id":"t.2_x-3","name":"Hotel B","site_id":"s-1","ttl_seconds":3600,"demo":true}',
  ttlMin: '{"external_id":"a","name":"n","ttl_seconds":60}',
  ttlMax: '{"external_id":"a","name":"n","ttl_seconds":604800}',
  ttlLow: '{"external_id":"a","name":"n","ttl_seconds":59}',
  ttlHigh: '{"external_id":"a","name":"n","ttl_seconds":604801}',
  ttlFrac: '{"external_id":"a","name":"n","ttl_seconds":60.5}',
  ttlExp: '{"external_id":"a","name":"n","ttl_seconds":1e2}',
  ttlStr: '{"external_id":"a","name":"n","ttl_seconds":"60"}',
  ttlNull: '{"external_id":"a","name":"n","ttl_seconds":null}',
  ttlHuge: '{"external_id":"a","name":"n","ttl_seconds":1e400}',
  ttlBig: '{"external_id":"a","name":"n","ttl_seconds":9007199254740993}',
  demoStr: '{"external_id":"a","name":"n","demo":"yes"}',
  demoNull: '{"external_id":"a","name":"n","demo":null}',
  noExternal: '{"name":"n"}',
  noName: '{"external_id":"a"}',
  empty: '{}',
  extId65: JSON.stringify({ external_id: 'a'.repeat(65), name: 'n' }),
  extId64: JSON.stringify({ external_id: 'a'.repeat(64), name: 'n' }),
  extIdEmpty: '{"external_id":"","name":"n"}',
  extIdSpace: '{"external_id":"a b","name":"n"}',
  extIdSlash: '{"external_id":"a/b","name":"n"}',
  extIdNl: '{"external_id":"a\\n","name":"n"}',
  extIdUni: '{"external_id":"é","name":"n"}',
  extIdNum: '{"external_id":5,"name":"n"}',
  siteBad: '{"external_id":"a","name":"n","site_id":"x y"}',
  siteEmpty: '{"external_id":"a","name":"n","site_id":""}',
  siteNull: '{"external_id":"a","name":"n","site_id":null}',
  nameEmpty: '{"external_id":"a","name":""}',
  name200: JSON.stringify({ external_id: 'a', name: 'x'.repeat(200) }),
  name201: JSON.stringify({ external_id: 'a', name: 'x'.repeat(201) }),
  nameNum: '{"external_id":"a","name":7}',
  nameUni: '{"external_id":"a","name":"Khách sạn \ud83c\udfe8 \u00e9"}',
  nameAstral200: JSON.stringify({ external_id: 'a', name: '\u{1F3E8}'.repeat(100) }),
  nameAstral101: JSON.stringify({ external_id: 'a', name: '\u{1F3E8}'.repeat(101) }),
  nameTab: '{"external_id":"a","name":"a\tb"}',
  nameNl: '{"external_id":"a","name":"a\nb\r"}',
  nameLone: '{"external_id":"a","name":"x\ud800y"}',
  nameFffd: '{"external_id":"a","name":"x\ufffdy"}',
  nameNul: '{"external_id":"a","name":"x\u0000y"}',
  nameUs: '{"external_id":"a","name":"x\u001fy"}',
  nameQuote: '{"external_id":"a","name":"say \\"hi\\" \\\\ /"}',
  extra: '{"external_id":"a","name":"n","x":1}',
  dupKey: '{"external_id":"a","external_id":"b","name":"n"}',
  protoKey: '{"external_id":"a","name":"n","__proto__":{"a":1}}',
  arr: '[]',
  nul: 'null',
  str: '"x"',
  num: '5',
  tru: 'true',
  blank: '',
  space: '   ',
  trunc: '{',
  garbage: 'nope',
  bom: '\ufeff{"external_id":"a","name":"n"}',
  padded: ' \n{"external_id":"a","name":"n"}\t ',
  trailing: '{"external_id":"a","name":"n"} x',
  rawNl: '{"external_id":"a","name":"a\nb"}',
  jNul: String.raw`{"external_id":"a","name":"x\u0000y"}`,
  jLone: String.raw`{"external_id":"a","name":"x\ud800y"}`,
  jLoneLow: String.raw`{"external_id":"a","name":"x\udc00y"}`,
  jPair: String.raw`{"external_id":"a","name":"x\ud83c\udfe8y"}`,
  jTabEsc: String.raw`{"external_id":"a","name":"x\ty\n\r\b\f\/\\"}`,
  jUs: String.raw`{"external_id":"a","name":"x\u001fy"}`,
  jExt: String.raw`{"external_id":"a\u0062","name":"n"}`,
  jExtLone: String.raw`{"external_id":"a\ud800","name":"n"}`,
  jBadEsc: String.raw`{"external_id":"a","name":"x\qy"}`,
  jKeyEsc: String.raw`{"external\u005fid":"a","name":"n"}`,
  ttlNegZero: '{"external_id":"a","name":"n","ttl_seconds":-0}',
  ttl60p0: '{"external_id":"a","name":"n","ttl_seconds":60.0}',
  ttlE: '{"external_id":"a","name":"n","ttl_seconds":6E+1}',
  ttlNeg: '{"external_id":"a","name":"n","ttl_seconds":-5}',
  ttl5p5: '{"external_id":"a","name":"n","ttl_seconds":5.5}',
  ttlHighFrac: '{"external_id":"a","name":"n","ttl_seconds":604800.5}',
  ttl1e21: '{"external_id":"a","name":"n","ttl_seconds":1e21}',
  ttlNeg1e21: '{"external_id":"a","name":"n","ttl_seconds":-1e21}',
  ttlSafe2: '{"external_id":"a","name":"n","ttl_seconds":9007199254740992}',
  ttlNegBig: '{"external_id":"a","name":"n","ttl_seconds":-9007199254740993}',
  ttlTrue: '{"external_id":"a","name":"n","ttl_seconds":true}',
  ttlArr: '{"external_id":"a","name":"n","ttl_seconds":[]}',
  ttlLead0: '{"external_id":"a","name":"n","ttl_seconds":0120}',
  ttlPlus: '{"external_id":"a","name":"n","ttl_seconds":+120}',
  ttlDot: '{"external_id":"a","name":"n","ttl_seconds":120.}',
  ttlDotFirst: '{"external_id":"a","name":"n","ttl_seconds":.5}',
  ttlHex: '{"external_id":"a","name":"n","ttl_seconds":0x80}',
  ttlNaN: '{"external_id":"a","name":"n","ttl_seconds":NaN}',
  ttlInf: '{"external_id":"a","name":"n","ttl_seconds":Infinity}',
  trailComma: '{"external_id":"a","name":"n",}',
  single: "{'external_id':'a'}",
  unquoted: '{external_id:"a"}',
  comment: '{"external_id":"a","name":"n"}//x',
  nbsp: '{"external_id":"a",\u00a0"name":"n"}',
  emptyKey: '{"":1,"external_id":"a","name":"n"}',
  deepDefer: '['.repeat(150) + ']'.repeat(150),
  deep: '{"external_id":"a","name":"n","x":[[[[[[[[[[1]]]]]]]]]]}',
  nameArr: '{"external_id":"a","name":["x"]}',
  nameObj: '{"external_id":"a","name":{}}',
  extNull: '{"external_id":null,"name":null}',
  allBad: '{"external_id":"!","name":"","site_id":"!","ttl_seconds":1,"demo":3}',
};

const statusBodies: Record<string, string> = {
  unknown: '{"code":"ZZZZ-9999"}',
  short: '{"code":"abc"}',
  min: '{"code":"abcd"}',
  long64: JSON.stringify({ code: 'a'.repeat(64) }),
  long65: JSON.stringify({ code: 'a'.repeat(65) }),
  astral: JSON.stringify({ code: '\u{1F3E8}'.repeat(33) }),
  num: '{"code":1234}',
  missing: '{}',
  nul: 'null',
  arr: '[]',
  blank: '',
  bad: '{',
  extra: '{"code":"abcd","x":1}',
  tab: '{"code":"ab\tcd"}',
  lone: '{"code":"ab\ud800cd"}',
  jLone: String.raw`{"code":"ab\ud800cd"}`,
  jNul: String.raw`{"code":"ab\u0000cd"}`,
  jTab: String.raw`{"code":"ab\tcd"}`,
  jPair: String.raw`{"code":"ab\ud83c\udfe8"}`,
  trail: '{"code":"abcd",}',
  codeBool: '{"code":true}',
  dupCode: '{"code":"abcd","code":"x"}',
  dupCode2: '{"code":"x","code":"abcd"}',
  codeNl: '{"code":"ab\\ncd"}',
  codeLead: '  {"code":"abcd"}  ',
  codeNull: '{"code":null}',
  codeObj: '{"code":{}}',
  real: '__REAL__',
};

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
    got['status/GET'] = await shape(await app.request(`${BASE}/deploy/status`, {}, env));
    got['deploy/page'] = await shape(await app.request(`${BASE}/deploy`, {}, env));
    got['deploy/pageSlash'] = await shape(await app.request(`${BASE}/deploy/`, {}, env));
    got['deploy/pageOrigin'] = await shape(await app.request('http://localhost:8787/deploy', {}, env));
    got['bench/ok'] = await shape(await app.request(`${BASE}/bench/${benchToken}`, {}, env));
    got['bench/miss'] = await shape(await app.request(`${BASE}/bench/nope`, {}, env));
    got['bench/missUni'] = await shape(await app.request(`${BASE}/bench/%E2%82%AC`, {}, env));
    got['bench/slash'] = await shape(await app.request(`${BASE}/bench/`, {}, env));
    if (process.env.CAPTURE) writeFileSync(GOLDEN, JSON.stringify(got, null, 1) + '\n');
    expect(got).toEqual(JSON.parse((await import('node:fs')).readFileSync(GOLDEN, 'utf8')));
  });
});
