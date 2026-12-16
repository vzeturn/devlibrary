// RT-3590 slice 7: goldens captured from the TS before it moved to Rust (site check, DER reads, CSR gate).
// The generator that captured the corpus from the old TS is in commit 9fc55fa1.
import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { leafCert } from '../src/domain/der';
import { checkCsr } from '../src/domain/edgeCsr';
import { checkSite, siteRequirement } from '../src/domain/site';
import { pem } from './edgeFixtures';

const FILE = new URL('./golden/hubDomain.json.gz', import.meta.url);

type Gold = {
  reqs: unknown[];
  surveys: (string | null)[];
  site: [number, number, number | string | null, number | string, unknown][];
  csrBase: string;
  csrName: string;
  csrPems: string[];
  csr: [string, ...unknown[]][];
  certBase: string;
  certs: string[];
  cert: [string, ...unknown[]][];
};

const num = (v: number | string): number => (typeof v === 'string' ? Number(v) : v);

function runSite(g: Gold, [ri, si, at, now]: [number, number, number | string | null, number | string, unknown]): unknown {
  const raw = g.surveys[si];
  const survey = raw === null || raw === undefined ? undefined : JSON.parse(raw);
  const req = siteRequirement.parse(g.reqs[ri]);
  return checkSite(req, survey, at === null ? null : num(at), num(now));
}

function sum(b: Uint8Array): number {
  let h = 2166136261;
  for (const x of b) h = Math.imul(h ^ x, 16777619) >>> 0;
  return h;
}
async function runCsr(text: string, name: string): Promise<string> {
  try {
    const r = await checkCsr(text, name);
    return 'ok:' + r.spki + ':' + r.der.length + ':' + sum(r.der);
  } catch (e) {
    return 'err:' + (e as Error).constructor.name + ':' + (e as Error).message;
  }
}
function runCert(text: string): string {
  try {
    const r = leafCert(text);
    return 'ok:' + r.spki + ':' + r.notAfter;
  } catch (e) {
    return 'err:' + (e as Error).constructor.name + ':' + (e as Error).message;
  }
}

function derOf(p: string): Uint8Array {
  return Uint8Array.from(atob(p.replace(/-----[A-Z ]+-----|\s+/g, '')), (c) => c.charCodeAt(0));
}
const repem = (label: string, d: Uint8Array) => pem(label, d);

// DER builders for cert variants (edgeFixtures only does one shape).
function csrInput(g: Gold, c: [string, ...unknown[]]): string {
  const der = derOf(g.csrBase);
  if (c[0] === 'p') return g.csrPems[c[1] as number]!;
  if (c[0] === 'm') {
    const d = der.slice();
    d[c[1] as number] = c[2] as number;
    return repem('CERTIFICATE REQUEST', d);
  }
  if (c[0] === 't') return repem('CERTIFICATE REQUEST', der.slice(0, c[1] as number));
  return repem('CERTIFICATE REQUEST', c[1] === 0 ? new Uint8Array([0x30, 0x84, 0xff, 0xff, 0xff, 0xff]) : new Uint8Array([...der, 0]));
}
function certInput(g: Gold, c: [string, ...unknown[]]): string {
  const der = derOf(g.certBase);
  if (c[0] === 'p') return g.certs[c[1] as number]!;
  if (c[0] === 'm') {
    const d = der.slice();
    d[c[1] as number] = c[2] as number;
    return repem('CERTIFICATE', d);
  }
  return repem('CERTIFICATE', der.slice(0, c[1] as number));
}

const g = JSON.parse(gunzipSync(readFileSync(FILE.pathname)).toString('utf8')) as Gold;
describe('hub domain goldens (captured from the TS before the Rust port)', () => {
  it('checkSite', () => {
    const bad = g.site.filter((c) => JSON.stringify(runSite(g, c)) !== JSON.stringify(c[4]));
    expect(bad.slice(0, 3)).toEqual([]);
    expect(g.site.length).toBeGreaterThan(500);
  });
  it('checkCsr', async () => {
    const bad: unknown[] = [];
    for (const c of g.csr) {
      const got = await runCsr(csrInput(g, c), g.csrName);
      if (got !== c[c.length - 1]) bad.push([c.slice(0, -1), got, c[c.length - 1]]);
    }
    expect(bad.slice(0, 3)).toEqual([]);
  });
  it('leafCert', () => {
    const bad: unknown[] = [];
    for (const c of g.cert) {
      const got = runCert(certInput(g, c));
      if (got !== c[c.length - 1]) bad.push([c.slice(0, -1), got, c[c.length - 1]]);
    }
    expect(bad.slice(0, 3)).toEqual([]);
  });
});
