// RT-3590 slice 7: goldens captured from the TS before it moved to Rust (site check, DER reads, CSR gate).
// Regenerate only against a reference implementation: HUB_GOLDEN_GEN=1 npx vitest run test/hubDomainGolden.test.ts
import { readFileSync, writeFileSync } from 'node:fs';
import { gunzipSync, gzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { toBase64 } from '../src/domain/der';
import { checkCsr } from '../src/domain/edgeCsr';
import { leafCert } from '../src/domain/der';
import { checkSite, siteRequirement } from '../src/domain/site';
import { certPem, csrPem, hostKey, pem } from './edgeFixtures';

const FILE = new URL('./golden/hubDomain.json.gz', import.meta.url);
const NOW = 1_700_000_000;
const DAY = 86_400;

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
const enc = (n: number | null): number | string | null => (n === null ? null : Number.isNaN(n) ? 'NaN' : n);

function runSite(g: Gold, [ri, si, at, now]: [number, number, number | string | null, number | string, unknown]): unknown {
  const raw = g.surveys[si];
  const survey = raw === null ? undefined : JSON.parse(raw);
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
type B = Uint8Array;
function tlv(tag: number, ...parts: B[]): B {
  const body = parts.flatMap((p) => [...p]);
  const n = body.length;
  const len = n < 128 ? [n] : n < 256 ? [0x81, n] : [0x82, n >> 8, n & 0xff];
  return new Uint8Array([tag, ...len, ...body]);
}
const seq = (...p: B[]) => tlv(0x30, ...p);
const oid = (...b: number[]) => tlv(0x06, new Uint8Array(b));
const ascii = (tag: number, s: string) => tlv(tag, new TextEncoder().encode(s));
const ALG = seq(oid(0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02));
function certWith(spki: B, opts: { v1?: boolean; tag?: number; notAfter?: string; notBefore?: string; extra?: B[] }): string {
  const tag = opts.tag ?? 0x17;
  const head = opts.v1 ? [] : [tlv(0xa0, tlv(0x02, new Uint8Array([2])))];
  const tbs = seq(...head, tlv(0x02, new Uint8Array([1])), ALG, seq(), seq(ascii(tag, opts.notBefore ?? '240101000000Z'), ascii(tag, opts.notAfter ?? '260101000000Z')), seq(), spki, ...(opts.extra ?? []));
  return pem('CERTIFICATE', seq(tbs, ALG, tlv(0x03, new Uint8Array([0]))));
}

async function build(): Promise<Gold> {
  const host = await hostKey();
  const csrName = 'muine.lan.azolo.vn';
  const base = await csrPem(host, { names: [csrName] });
  const csrPems = [
    base,
    await csrPem(host, { names: [csrName], commonName: csrName }),
    await csrPem(host, { names: [csrName], commonName: 'other.lan.azolo.vn' }),
    await csrPem(host, { names: ['other.lan.azolo.vn'] }),
    await csrPem(host, { names: [csrName, 'b.lan.azolo.vn'] }),
    await csrPem(host, { names: [] }),
    await csrPem(host, { names: ['x'.repeat(200) + '.' + csrName] }),
    '',
    'x',
    '-----BEGIN CERTIFICATE REQUEST-----\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\n!!!!\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\nQQ\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\nQQ=\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\nQUJDRA==\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\nMAA=\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN CERTIFICATE REQUEST-----\nMAMCAQA=\n-----END CERTIFICATE REQUEST-----',
    '-----BEGIN NEW CERTIFICATE REQUEST-----\nMAA=\n-----END NEW CERTIFICATE REQUEST-----',
    'junk\n' + base + '\nmore junk',
    base.replace(/\n/g, '\r\n'),
    base + base,
    base.replace('REQUEST-----\n', 'REQUEST-----\n\t  ').replace('\n-----END', '  \n\n-----END'),
    'é中😀' + base,
  ];
  const baseDer = derOf(base);
  const csr: Gold['csr'] = [];
  const csrCases: [string, ...unknown[]][] = [];
  for (let i = 0; i < csrPems.length; i++) csrCases.push(['p', i]);
  for (let pos = 0; pos < baseDer.length; pos++) for (const v of [0x00, 0xff, 0x80, 0x31]) if (baseDer[pos] !== v) csrCases.push(['m', pos, v]);
  for (let n = 0; n < baseDer.length; n += 3) csrCases.push(['t', n]);
  csrCases.push(['n', 0], ['n', 1]);
  void csr;

  const spki = host.spki;
  const certs = [
    certPem(spki, 1_900_000_000),
    certWith(spki, {}),
    certWith(spki, { v1: true }),
    certWith(spki, { tag: 0x18, notAfter: '20491231235959Z' }),
    certWith(spki, { tag: 0x18, notAfter: '00500101000000Z' }),
    certWith(spki, { notAfter: '491231235959Z' }),
    certWith(spki, { notAfter: '500101000000Z' }),
    certWith(spki, { notAfter: '241301000000Z' }),
    certWith(spki, { notAfter: '240230250000Z' }),
    certWith(spki, { notAfter: '240100000000Z' }),
    certWith(spki, { notAfter: '2401010000Z' }),
    certWith(spki, { notAfter: '260101000000' }),
    certWith(spki, { notAfter: '26010100000z' }),
    certWith(spki, { notAfter: '260101000000Z\n' }),
    certWith(spki, { notAfter: '﻿260101000000Z' }),
    certWith(spki, { notAfter: '١٢٠101000000Z' }),
    certWith(spki, { tag: 0x13, notAfter: '260101000000Z' }),
    certWith(spki, { tag: 0x18, notAfter: '99991231235959Z' }),
    certWith(spki, { tag: 0x18, notAfter: '19700101000000Z' }),
    certWith(spki, { tag: 0x18, notAfter: '19691231235959Z' }),
    certWith(spki, { tag: 0x18, notAfter: '00000101000000Z' }),
    certWith(spki, { tag: 0x18, notAfter: '20240229120000Z' }),
    certWith(spki, { tag: 0x18, notAfter: '20240332250000Z' }),
    '',
    'nothing',
    '-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----',
    '-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----',
    '-----BEGIN CERTIFICATE-----\nMAMwAA==\n-----END CERTIFICATE-----',
    '-----BEGIN CERTIFICATE-----\nMAYwBAIBAQ==\n-----END CERTIFICATE-----',
    '-----BEGIN CERTIFICATE-----\nMAA\n-----END CERTIFICATE-----',
    '-----BEGIN CERTIFICATE-----\n@@@@\n-----END CERTIFICATE-----',
    'chain:\n' + certPem(spki, 1_900_000_000) + certPem(spki, 1_800_000_000),
    certPem(spki, 1_900_000_000).replace(/\n/g, '\r\n'),
  ];
  const certDer = derOf(certs[0]!);
  const certCases: [string, ...unknown[]][] = [];
  for (let i = 0; i < certs.length; i++) certCases.push(['p', i]);
  for (let pos = 0; pos < certDer.length; pos++) for (const v of [0x00, 0xff, 0x31]) if (certDer[pos] !== v) certCases.push(['m', pos, v]);
  for (let n = 0; n < certDer.length; n += 3) certCases.push(['t', n]);

  const fam = (family: unknown, nt?: unknown) => ({ family, ...(nt === undefined ? {} : { nt_version: nt }) });
  const surveys: unknown[] = [];
  const db = (over: Record<string, unknown> = {}) => ({ engine: { major: 10, name: 'SQL Server 2008 R2' }, database: { name: 'D', compatibility_level: 100, collation: 'Vietnamese_CI_AS' }, grants: { sysadmin: false, db_owner: false, execute: true, create_procedure: true, alter_dbo: true }, warnings: ['engine_pre_2012', 'express_edition'], probe: { ok: true, checked: 12, missing: [] }, ...over });
  const mk = (host: unknown, databases: unknown) => ({ host, databases });
  const D = (over?: Record<string, unknown>) => ({ SMILE_FO: db(over) });
  surveys.push(mk(fam('windows', '6.1'), D()));
  for (const nt of ['6.0', '6.1.7601', '6.2', '10.0', '', ' 6.1', '6.1 ', '0x10', '1e1', 'abc', '6.', '.6', '6', '6.1.', '6..1', '7', 'Infinity', '-1', '1_0', '٠', 6.1, null, '6.1\n', '0b11', '0o7', '+6.1', '6.01', '06.1', '5.9999'])
    surveys.push(mk(fam('windows', nt), D()));
  for (const f of ['linux', 'macos', '', null, 5, true, ['windows'], { a: 1 }, 'Windows', 'windóws'])
    surveys.push(mk(fam(f, '6.1'), D()));
  surveys.push(mk({}, D()), mk(null, D()), mk([], D()), mk('windows', D()), { databases: D() }, { host: fam('windows', '6.1') }, { host: fam('windows', '6.1'), databases: null }, { host: fam('windows', '6.1'), databases: [] }, { host: fam('windows', '6.1'), databases: 'x' }, {}, [], 'str', 5, true, 0, '');
  const h = mk(fam('windows', '6.1'), {});
  for (const over of [
    {}, { engine: { major: 9 } }, { engine: { major: 11 } }, { engine: { major: '10' } }, { engine: { major: null } }, { engine: {} }, { engine: null }, { engine: 5 }, { engine: { major: 1e21 } }, { engine: { major: -0.5 } }, { engine: { major: 10.5 } }, { engine: { major: 1e-7 } }, { engine: { major: 123456789012345680000 } },
    { database: { compatibility_level: 90 } }, { database: { compatibility_level: '100' } }, { database: {} }, { database: null }, { database: { compatibility_level: 99.9 } }, { database: { compatibility_level: 1e300 } },
    { grants: { sysadmin: true } }, { grants: { db_owner: true } }, { grants: { sysadmin: 'true' } }, { grants: {} }, { grants: null }, { grants: [] }, { grants: { execute: true } }, { grants: { create_procedure: true } }, { grants: { execute: 1, create_procedure: true } }, { grants: { execute: true, create_procedure: true, backup_database: false } },
    { warnings: [] }, { warnings: ['database_read_only'] }, { warnings: ['database_read_only', 'express_edition'] }, { warnings: [1, null, 'database_read_only', {}] }, { warnings: 'database_read_only' }, { warnings: null }, { warnings: undefined }, { warnings: ['é', 'express_edition'] },
    { probe: undefined }, { probe: null }, { probe: { ok: true } }, { probe: { ok: false } }, { probe: { ok: 1 } }, { probe: 5 }, { probe: 'x' }, { probe: [] },
    { probe: { ok: false, missing: [{ kind: 'proc', name: 'a' }] } },
    { probe: { ok: false, missing: [{ kind: 'proc', name: 'a' }, { kind: 'table', name: 'b' }, {}, null, 5, 'str', [1, 2], { kind: null, name: 7 }, { kind: true, name: { x: 1 } }, { kind: [1, [2, null, 3]], name: 'é😀' }] } },
    { probe: { ok: false, missing: 'many' } }, { probe: { ok: false, missing: null } }, { probe: { ok: false, missing: {} } }, { probe: { ok: false, missing: [] } },
    { probe: { ok: false, missing: [{ kind: 1e21, name: 1e-7 }, { kind: 0.1, name: -0 }, { kind: 123456789.123, name: NaN }] } },
  ]) surveys.push(mk(fam('windows', '6.1'), D(over)));
  surveys.push(h, mk(fam('windows', '6.1'), { OTHER: db() }), mk(fam('windows', '6.1'), { SMILE_FO: null }), mk(fam('windows', '6.1'), { SMILE_FO: 5 }), mk(fam('windows', '6.1'), { SMILE_FO: [] }), mk(fam('windows', '6.1'), { SMILE_FO: 'x' }), mk(fam('windows', '6.1'), { SMILE_FO: db(), b: db({ engine: { major: 1 } }), a: db(), 123: db({ grants: {} }), 7: db() }));
  surveys.push(mk(fam('windows', '6.1'), { constructor: db() }), mk(fam('windows', '6.1'), { toString: null }), mk(fam('windows', '6.1'), JSON.parse('{"__proto__":{"engine":{"major":1}}}')));

  const requirements: unknown[] = [
    { host: { min_nt_version: '6.1', families: ['windows'] }, databases: { SMILE_FO: { min_engine_major: 10, min_compatibility: 100, grants: ['execute', 'create_procedure'], forbid_warnings: ['database_read_only'], probe_ok: true } } },
    {},
    { host: { min_nt_version: '10.0' } },
    { host: { families: ['windows', 'linux'] } },
    { host: { families: [] } },
    { host: { min_nt_version: '6.1', families: ['linux'] } },
    { databases: { SMILE_FO: {} } },
    { databases: { SMILE_FO: { min_engine_major: 11, min_compatibility: 110, grants: ['sysadmin', 'db_owner', 'create_table', 'view_definition', 'backup_database', 'create_function'], forbid_warnings: ['engine_pre_2012', 'express_edition', 'x'], probe_ok: true } } },
    { databases: { SMILE_FO: { grants: ['execute'] }, OTHER: { min_engine_major: 9 } } },
    { databases: { constructor: {}, toString: { min_engine_major: 8 }, SMILE_FO: { probe_ok: true }, b: {}, a: { forbid_warnings: ['w'] }, 123: {}, 7: { probe_ok: true } } },
    { host: { min_nt_version: '6.1', families: ['windows'] }, databases: { SMILE_FO: { min_engine_major: 8, min_compatibility: 80 }, 'Caf.e-1_2': { min_engine_major: 40 } } },
  ];
  const surveyJson: (string | null)[] = [];
  for (const s of surveys) surveyJson.push(JSON.stringify(s));
  surveyJson.push(null);
  const nullIdx = surveyJson.length - 1;
  const site: Gold['site'] = [];
  const times: [number | string | null, number | string][] = [[NOW, NOW], [NOW - 3 * DAY, NOW], [NOW - 3 * DAY - 1, NOW], [NOW - 10 * DAY - 5, NOW], [NOW + 100, NOW], [null, NOW]];
  for (let ri = 0; ri < requirements.length; ri++) {
    for (let si = 0; si < surveyJson.length; si++) {
      if (ri > 1 && si % 2 === 1 && si !== nullIdx) continue;
      site.push([ri, si, NOW, NOW, null]);
    }
  }
  for (const [at, now] of times) for (const ri of [0, 6]) for (const si of [0, 1, 40, nullIdx]) site.push([ri, si, at, now, null]);
  site.push([0, 0, 'NaN', NOW, null], [0, 0, NOW, 'NaN', null], [0, 0, 'Infinity', NOW, null], [0, 0, NOW - 1e12, NOW, null], [0, 0, NOW - 3 * DAY - 0.5, NOW, null], [0, 0, 0, 1e21, null], [0, 0, NOW - 12345.678 * DAY, NOW, null]);
  void enc;
  const g: Gold = { reqs: requirements, surveys: surveyJson, site, csrBase: base, csrName, csrPems, csr: csrCases, certBase: certs[0]!, certs, cert: certCases };
  return g;
}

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

if (process.env.HUB_GOLDEN_GEN) {
  it('captures the goldens', async () => {
    const g = await build();
    for (const c of g.site) c[4] = runSite(g, c);
    for (const c of g.csr) c.push(await runCsr(csrInput(g, c), g.csrName));
    for (const c of g.cert) c.push(runCert(certInput(g, c)));
    writeFileSync(FILE, gzipSync(JSON.stringify(g), { level: 9 })); // gzip keeps the corpus well under the 150 KB budget
  }, 120_000);
} else {
  const g = JSON.parse(gunzipSync(readFileSync(FILE)).toString('utf8')) as Gold;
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
}
void toBase64;
