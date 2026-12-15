import { expect, it } from 'vitest';
import { Hono } from 'hono';
import { primaryHost, servedOnFallback } from '../src/domain/hubUrls';
import { call } from '../src/wasm/hubCore';

// RT-3590 differential: the pre-port TS edge preamble (gate + /healthz of src/index.ts) is the oracle for crates/dl-hub-core edge.rs.
const oracle = new Hono<{ Bindings: { HUB_URLS?: string } }>();
oracle.use('*', async (c, next) => (primaryHost(c.env.HUB_URLS) && new URL(c.req.url).host !== primaryHost(c.env.HUB_URLS) && !servedOnFallback(new URL(c.req.url).pathname) ? c.json({ error: 'not_found' }, 404) : next()));
oracle.get('/healthz', (c) => c.json({ ok: true }));
const LISTS = ['', 'https://hub.test', 'https://hub.test, https://agent-hub.example.workers.dev/', 'https://hub.test:8443/base//, http://localhost:8787, https://hub.test:8443/base', 'http://insecure.test, ftp://x.test, https://ok.test:443', ' , ,https://a.test/x/y/ ', 'https://a.test,https://b.test,https://c.test,https://d.test,https://e.test,https://f.test', 'https://u:p@hub.test, https://hub.test?x=1, https://[::1]/, https://1.2.3/, https://hub.test/%41'];
const HOSTS = ['hub.test', 'agent-hub.example.workers.dev', 'other.test', 'localhost:8787', 'hub.test:8443', 'ok.test', 'a.test', 'f.test'];
const PATHS = ['/healthz', '/install.ps1', '/uninstall.ps1', '/v1/heartbeat', '/install/report', '/installx', '/admin', '/bench/tok', '/mcp', '/', '/healthz/', '/a%20b'];

it('Rust edge answers like the TS oracle on every combination, or defers (0 mismatches)', async () => {
  const bad: string[] = [];
  let decided = 0;
  for (const list of LISTS) for (const host of HOSTS) for (const path of PATHS) for (const method of ['GET', 'POST', 'HEAD']) {
    const url = `https://${host}${path}`, raw = call('edge', method, url, list);
    if (!raw) continue; // deferred: TS (the oracle itself) keeps answering
    const want = await oracle.request(url, { method }, { HUB_URLS: list }), nl = raw.indexOf('\n');
    decided++;
    if (Number(raw.slice(0, nl)) !== want.status || (method !== 'HEAD' && raw.slice(nl + 1) !== (await want.text())) || want.headers.get('content-type') !== 'application/json') bad.push(`${method} ${url} [${list}]`);
  }
  expect(bad).toEqual([]);
  expect(decided).toBeGreaterThan(300);
});
