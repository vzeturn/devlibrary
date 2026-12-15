import { expect, it } from 'vitest';
import golden from './golden/edge.json';
import { hubUrls } from '../src/domain/hubUrls';
import { call } from '../src/wasm/hubCore';

// RT-3590 differential: golden/edge.json holds the answers of the pre-port TS edge preamble (gate + /healthz, 8c53f504)
// for every list x host x path x method below: p = pass, n = 404 not_found, h = 200 {"ok":true}.
const LISTS = ['', 'https://hub.test', 'https://hub.test, https://agent-hub.example.workers.dev/', 'https://hub.test:8443/base//, http://localhost:8787, https://hub.test:8443/base', 'http://insecure.test, ftp://x.test, https://ok.test:443', ' , ,https://a.test/x/y/ ', 'https://a.test,https://b.test,https://c.test,https://d.test,https://e.test,https://f.test', 'HTTPS://Hub.Test/, https://u:p@z.test, https://z.test?x=1, https://z.test/#', 'x.test, ftp://a, https://q.test/?'];
const HOSTS = ['hub.test', 'agent-hub.example.workers.dev', 'other.test', 'localhost:8787', 'hub.test:8443', 'ok.test', 'a.test', 'f.test', '[::1]:8787', 'xn--exmple-cua.test', '1.2.3.4'];
const PATHS = ['/healthz', '/install.ps1', '/uninstall.ps1', '/v1/heartbeat', '/install/report', '/installx', '/admin', '/bench/tok', '/mcp', '/', '/healthz/', '/a%20b', '/healthz?x=1', '/admin?y=%41', '/v1/a?b#c', '/a/../healthz', '//x'];

it('Rust edge answers exactly like the old TS preamble (0 mismatches)', () => {
  let i = 0, bad = 0;
  for (const list of LISTS) for (const host of HOSTS) for (const path of PATHS) for (const method of ['GET', 'POST', 'HEAD']) {
    const raw = call('edge', method, new URL(`https://${host}${path}`).href, list); // the runtime hands over the normalised href
    const got = !raw ? 'p' : raw.startsWith('404') ? 'n' : 'h';
    if (got !== golden.edge[i++] || (raw && raw.slice(4) !== (got === 'n' ? '{"error":"not_found"}' : '{"ok":true}'))) bad++;
  }
  expect(bad).toBe(0);
  expect(i).toBe(golden.edge.length);
});

it('hubUrls (Rust) matches the old TS list parser on plain config', () => {
  LISTS.forEach((l, k) => expect(hubUrls(l), l).toEqual(golden.hubUrls[k]));
  expect(hubUrls(undefined)).toEqual([]);
});

it('exotic config entries are invalid by design (the old TS accepted some of them)', () => {
  for (const bad of ['https://[::1]/', 'https://1.2.3/', 'https://hub.test/%41', 'https://exämple.test']) expect(hubUrls(bad), bad).toEqual([]);
});
