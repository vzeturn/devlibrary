import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { putRelease } from '../src/repo/releases';
import golden from './golden/installRoutes.json';
import { manifestText, setNow, T0, testEnv, type TestEnv } from './helpers';

// RT-3590 slice 9: every install route x channel x product x bad input, captured from the TypeScript original
// (UPDATE_GOLDEN=1 rewrites the file); the Rust port must answer the same status, headers and body.
const BASE = 'https://hub.test';
const hash = (b: Uint8Array) => createHash('sha256').update(b).digest('hex').slice(0, 16) + ':' + b.length;
const art = (url: string, target = 'windows-x86_64', extra = '') => `{"target":"${target}","url":"${url}","sha256":"${'ab'.repeat(32)}","size":123${extra}}`;
const man = (version: string, channel: string, artifacts: string, tail = ''): string =>
  `{"product":"dl-agent","channel":"${channel}","version":"${version}","published_at":${T0},"rollout_percent":100,"min_version":null,"allow_downgrade":false,"artifacts":[${artifacts}],"key_id":"k","signature":"c2ln"${tail}}`;

async function seed(env: TestEnv): Promise<void> {
  const rows: [string, string, string][] = [
    ['1.0.0', 'canary', manifestText('1.0.0', 'canary', T0)],
    ['1.1.0', 'canary', man('1.1.0', 'canary', art(`${BASE}/v1/artifacts/dl-agent/1.1.0/windows-x86_64/dl-agent.exe`) + ',' + art('https://dl.test/b.exe', 'windows7-x86_64'))],
    ['1.2.0', 'canary', man('1.2.0', 'canary', art(`${BASE}/v1/artifacts/dl-agent/1.2.0/a%20b/dl.exe`))],
    ['1.3.0', 'canary', man('1.3.0', 'canary', art(`${BASE}/v1/artifacts/missing/key.exe`))],
    ['1.4.0', 'canary', man('1.4.0', 'canary', art(`${BASE}/other/x.exe`))],
    ['1.5.0', 'canary', man('1.5.0', 'canary', art('https://HUB.test/v1/artifacts/dl-agent/x.exe'))],
    ['1.6.0', 'canary', man('1.6.0', 'canary', art(`http://hub.test/v1/artifacts/x`))],
    ['1.7.0', 'canary', '{not json'],
    ['1.8.0', 'canary', '{"product":"dl-agent"}'],
    ['1.9.0', 'canary', man('1.9.0', 'canary', art('not a url'))],
    ['1.10.0', 'canary', man('1.10.0', 'canary', art(`${BASE}/v1/artifacts/dl-agent/%E0%A4%A`))],
    ['1.11.0', 'canary', man('1.11.0', 'canary', art(`${BASE}/v1/artifacts/dl-agent/ü/é.exe`, 'windows-x86_64', ',"size2":1'))],
    ['1.12.0', 'canary', man('1.12.0', 'canary', art('https://dl.test/a.exe').replace('"size":123', '"size":0'))],
    ['1.13.0', 'canary', man('1.13.0', 'canary', art('https://dl.test/a.exe').replace('"size":123', '"size":1.5'))],
    ['1.14.0', 'canary', man('1.14.0', 'canary', art('https://dl.test/a.exe').replace('"size":123', '"size":1e3'))],
    ['1.15.0', 'canary', man('1.15.0', 'canary', art('https://dl.test/a.exe') + ',' + art('https://dl.test/c.exe'))],
    ['1.16.0', 'canary', man('1.16.0', 'canary', '')],
    ['1.17.0', 'canary', man('1.17.0-rc.1+x', 'canary', art('https://dl.test/a.exe'), ',"kind":"content","urgent":true,"notes":"é"')],
    ['1.18.0', 'canary', man('1.18.0', 'canary', art(`${BASE}/v1/artifacts/dl-agent/1.18.0/\\u0061.exe`))],
    ['1.19.0', 'canary', man('1.19.0', 'canary', art('https://dl.test/a.exe?x=1#f'))],
    ['1.20.0', 'canary', 'null'],
    ['2.0.0', 'stable', manifestText('2.0.0', 'stable', T0 + 5)],
    ['2.1.0', 'stable', man('2.1.0', 'stable', art(`${BASE}/v1/artifacts/dl-agent/2.1.0/w.exe`))],
    ['3.0.0', 'canary', manifestText('3.0.0', 'canary', T0 + 9)],
  ];
  for (const [version, channel, manifest] of rows) await putRelease(env.DB, { product: 'dl-agent', version, channel: channel as 'canary', manifest, published_at: T0 + rows.length, created_at: T0 });
  await putRelease(env.DB, { product: 'other', version: '1.0.0', channel: 'stable', manifest: man('1.0.0', 'stable', art('https://dl.test/o.exe')), published_at: T0, created_at: T0 });
  for (const [k, v] of [['dl-agent/1.1.0/windows-x86_64/dl-agent.exe', 'one'], ['dl-agent/1.2.0/a b/dl.exe', 'two'], ['dl-agent/2.1.0/w.exe', 'stable'], ['dl-agent/1.18.0/a.exe', 'esc'], ['dl-agent/ü/é.exe', 'uni']]) await env.ARTIFACTS.put(k as string, v as string);
}

const versions = ['1.0.0', '1.1.0', '1.2.0', '1.3.0', '1.4.0', '1.5.0', '1.6.0', '1.7.0', '1.8.0', '1.9.0', '1.10.0', '1.11.0', '1.12.0', '1.13.0', '1.14.0', '1.15.0', '1.16.0', '1.17.0', '1.18.0', '1.19.0', '1.20.0', '2.0.0', '2.1.0', '3.0.0', '9.9.9', 'bad..', 'a/b', '1.0.0-rc.1'];
const products = ['dl-agent', 'other', 'nope', 'bad name'];
const channels = ['canary', 'stable', 'beta'];
const targets = ['windows-x86_64', 'windows7-x86_64', 'linux-aarch64', 'Bad'];

function paths(): string[] {
  const out: string[] = ['/install.ps1', '/uninstall.ps1', '/install/legacy.ps1', '/install/prereq/dotnet48.exe', '/install/prereq/sp1-x64.exe'];
  for (const p of products) for (const c of channels) for (const t of targets) {
    out.push(`/install/info/${p}/${c}/${t}`);
    if (p === 'dl-agent' && t === 'windows-x86_64') for (const v of ['1.1.0', '2.1.0', '9.9.9', '1.0.0-rc.1', '1.0.0+b', '1', 'x', '']) out.push(`/install/info/${p}/${c}/${t}?version=${v}`);
  }
  for (const p of ['dl-agent', 'other', 'bad name']) for (const c of ['canary', 'stable', 'beta']) for (const v of versions) {
    for (const t of ['windows-x86_64', 'windows7-x86_64', 'linux-aarch64', 'Bad']) if (p === 'dl-agent' || t === 'windows-x86_64') out.push(`/install/download/${p}/${c}/${v}/${t}`);
    out.push(`/install/manifest/${p}/${c}/${v}`);
  }
  return out;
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
    for (const path of paths()) {
      // The origin only reaches the scripts and the same-origin download check.
      if (origin !== BASE && !/^\/(install\.ps1|uninstall\.ps1|install\/legacy\.ps1|install\/download\/dl-agent\/canary)/.test(path)) continue;
      if (path.startsWith('/install/prereq/')) {
        for (const [i, u] of ups.entries()) {
          vi.stubGlobal('fetch', async () => new Response(u.body ? 'payload' : null, { status: u.ok ? 200 : 500, headers: u.len ? { 'Content-Length': u.len } : {} }));
          got.push(await snap(testEnvFor(), origin, path));
        }
        continue;
      }
      got.push(await snap(testEnvFor(), origin, path));
    }
  return got;
}
let shared: TestEnv;
const testEnvFor = (): TestEnv => shared;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  shared = testEnv();
  await seed(shared);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('install routes answer exactly as the TypeScript original', () => {
  it('matches every captured response', async () => {
    const got = await run();
    if (process.env.UPDATE_GOLDEN) writeFileSync(new URL('./golden/installRoutes.json', import.meta.url).pathname, JSON.stringify({ hdrs, got }));
    expect(got.length).toBeGreaterThan(400);
    expect({ hdrs, got }).toEqual(golden);
  });
});
