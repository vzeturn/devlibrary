import { expect, it } from 'vitest';
import { Hono } from 'hono';
import { hubUrls } from '../src/domain/hubUrls';
import { call } from '../src/wasm/hubCore';

// RT-3590 differential: the pre-port TS edge preamble (gate + /healthz, frozen here verbatim from src/index.ts and
// src/domain/hubUrls.ts) is the oracle for crates/dl-hub-core edge.rs.
const MAX = 5;
const loopback = (h: string) => h === 'localhost' || h === '127.0.0.1' || h === '[::1]';
function validHubUrl(raw: string): string | null {
  let u: URL;
  try { u = new URL(raw.trim()); } catch { return null; }
  if (u.username || u.password || u.search || u.hash) return null;
  if (u.protocol !== 'https:' && !(u.protocol === 'http:' && loopback(u.hostname))) return null;
  return `${u.protocol}//${u.host}${u.pathname.replace(/\/+$/, '')}`;
}
function oldHubUrls(value: string | undefined): string[] {
  const out: string[] = [];
  for (const part of (value ?? '').split(',')) { const url = part.trim() ? validHubUrl(part) : null; if (url && !out.includes(url) && out.length < MAX) out.push(url); }
  return out;
}
const oldPrimary = (v: string | undefined) => { const f = oldHubUrls(v)[0]; return f ? new URL(f).host : null; };
const oldFallback = (p: string) => p === '/healthz' || p === '/install.ps1' || p === '/uninstall.ps1' || p.startsWith('/v1/') || p.startsWith('/install/');
const oracle = new Hono<{ Bindings: { HUB_URLS?: string } }>();
oracle.use('*', async (c, next) => {
  const primary = oldPrimary(c.env.HUB_URLS), url = new URL(c.req.url);
  if (primary && url.host !== primary && !oldFallback(url.pathname)) return c.json({ error: 'not_found' }, 404);
  await next();
});
oracle.get('/healthz', (c) => c.json({ ok: true }));
const LISTS = ['', 'https://hub.test', 'https://hub.test, https://agent-hub.example.workers.dev/', 'https://hub.test:8443/base//, http://localhost:8787, https://hub.test:8443/base', 'http://insecure.test, ftp://x.test, https://ok.test:443', ' , ,https://a.test/x/y/ ', 'https://a.test,https://b.test,https://c.test,https://d.test,https://e.test,https://f.test', 'HTTPS://Hub.Test/, https://u:p@z.test, https://z.test?x=1, https://z.test/#', 'x.test, ftp://a, https://q.test/?'];
const HOSTS = ['hub.test', 'agent-hub.example.workers.dev', 'other.test', 'localhost:8787', 'hub.test:8443', 'ok.test', 'a.test', 'f.test', '[::1]:8787', 'xn--exmple-cua.test', '1.2.3.4'];
const PATHS = ['/healthz', '/install.ps1', '/uninstall.ps1', '/v1/heartbeat', '/install/report', '/installx', '/admin', '/bench/tok', '/mcp', '/', '/healthz/', '/a%20b', '/healthz?x=1', '/admin?y=%41', '/v1/a?b#c', '/a/../healthz', '//x'];

it('Rust edge answers exactly like the old TS preamble (0 mismatches)', async () => {
  const bad: string[] = [];
  let total = 0;
  for (const list of LISTS) for (const host of HOSTS) for (const path of PATHS) for (const method of ['GET', 'POST', 'HEAD']) {
    const url = `https://${host}${path}`, raw = call('edge', method, new URL(url).href, list); // the runtime hands over the normalised href
    const want = await oracle.request(url, { method }, { HUB_URLS: list }), body = method === 'HEAD' ? '' : await want.text();
    const json = want.headers.get('content-type') === 'application/json';
    const got = raw ? `${raw.slice(0, 3)} ${method === 'HEAD' ? '' : raw.slice(4)}` : 'pass';
    const exp = json ? `${want.status} ${body}` : 'pass';
    total++;
    if (got !== exp) bad.push(`${method} ${url} [${list}] got ${got} want ${exp}`);
  }
  expect(bad).toEqual([]);
  expect(total).toBeGreaterThan(5000);
});

it('hubUrls (Rust) matches the old TS list parser on plain config', () => {
  for (const l of LISTS) expect(hubUrls(l), l).toEqual(oldHubUrls(l));
  expect(hubUrls(undefined)).toEqual([]);
});

it('exotic config entries are invalid by design (the old TS accepted some of them)', () => {
  for (const bad of ['https://[::1]/', 'https://1.2.3/', 'https://hub.test/%41', 'https://exämple.test']) expect(hubUrls(bad), bad).toEqual([]);
});
