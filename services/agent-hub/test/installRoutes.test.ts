import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { putRelease } from '../src/repo/releases';
import golden from './golden/installRoutes.json';
import seedData from './golden/installSeed.json';
import { setNow, T0, testEnv, type TestEnv } from './helpers';

// RT-3590 slice 9: every install route x channel x product x bad input, captured from the TypeScript original
// (UPDATE_GOLDEN=1 rewrites the file); the Rust port must answer the same status, headers and body.
const { rows, paths } = seedData;
const BASE = 'https://hub.test';
const hash = (b: Uint8Array) => createHash('sha256').update(b).digest('hex').slice(0, 16) + ':' + b.length;

async function seed(env: TestEnv): Promise<void> {
  for (const [version = '', channel = '', manifest = '', product = 'dl-agent'] of rows as string[][]) await putRelease(env.DB, { product, version, channel: channel as 'canary', manifest, published_at: T0 + (product === 'other' ? 0 : 24), created_at: T0 });
  for (const [k, v] of [['dl-agent/1.1.0/windows-x86_64/dl-agent.exe', 'one'], ['dl-agent/1.2.0/a b/dl.exe', 'two'], ['dl-agent/2.1.0/w.exe', 'stable'], ['dl-agent/1.18.0/a.exe', 'esc'], ['dl-agent/ü/é.exe', 'uni']]) await env.ARTIFACTS.put(k as string, v as string);
}

const hdrs: string[] = [];
async function snap(env: TestEnv, origin: string, path: string): Promise<string> {
  const res = await app.request(origin + path, {}, env);
  const h = [...res.headers.entries()].sort().map(([k, v]) => k + ': ' + v).join('|');
  if (!hdrs.includes(h)) hdrs.push(h);
  const loc = res.status >= 300 && res.status < 400;
  return [res.status, hdrs.indexOf(h), loc ? '' : hash(new Uint8Array(await res.arrayBuffer()))].join(' ');
}

type Up = { ok: boolean; body: boolean; len: string | null };
async function run(): Promise<string[]> {
  const got: string[] = [];
  const ups: Up[] = [{ ok: true, body: true, len: '77' }, { ok: true, body: true, len: null }, { ok: false, body: true, len: '1' }, { ok: true, body: false, len: '1' }];
  for (const origin of [BASE, 'http://localhost:8787'])
    for (const path of paths) {
      // The origin only reaches the scripts and the same-origin download check.
      if (origin !== BASE && !/^\/(install\.ps1|uninstall\.ps1|install\/legacy\.ps1|install\/download\/dl-agent\/canary)/.test(path)) continue;
      if (path.startsWith('/install/prereq/')) {
        for (const [i, u] of ups.entries()) {
          vi.stubGlobal('fetch', async () => new Response(u.body ? 'payload' : null, { status: u.ok ? 200 : 500, headers: u.len ? { 'Content-Length': u.len } : {} }));
          got.push(await snap(shared, origin, path));
        }
        continue;
      }
      got.push(await snap(shared, origin, path));
    }
  return got;
}
let shared: TestEnv;

beforeEach(async () => (vi.useFakeTimers({ toFake: ['Date'] }), setNow(T0), (shared = testEnv()), seed(shared)));
afterEach(() => void (vi.useRealTimers(), vi.unstubAllGlobals()));

it('answers 404 artifact_not_found for a key with a control character', async () => {
  for (const tail of ['key%09x', 'key%0Ax', 'key%0Dx']) {
    await putRelease(shared.DB, { product: 'dl-agent', version: '9.0.0', channel: 'canary', manifest: (rows as string[][])[0]![2]!.replace('https://dl.test/a.exe', `${BASE}/v1/artifacts/${tail}`), published_at: T0 + 24, created_at: T0 });
    const res = await app.request(`${BASE}/install/download/dl-agent/canary/9.0.0/windows-x86_64`, {}, shared);
    expect([res.status, await res.text()]).toEqual([404, '{"error":"artifact_not_found"}']);
  }
});

describe('install routes answer exactly as the TypeScript original', () => {
  it('matches every captured response', async () => {
    const got = await run();
    if (process.env.UPDATE_GOLDEN) writeFileSync(new URL('./golden/installRoutes.json', import.meta.url).pathname, JSON.stringify({ hdrs, got }));
    expect(got.length).toBeGreaterThan(400);
    expect({ hdrs, got }).toEqual(golden);
  });
});
