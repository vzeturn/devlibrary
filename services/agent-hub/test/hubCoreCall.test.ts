import { createHash } from 'node:crypto';
import { expect, it, vi } from 'vitest';
import legacy from './golden/benchLegacyBody.json';
import { call, runIo } from '../src/wasm/hubCore';
import { adoptAgent, isAdopted } from '../src/repo/rtAdopted';
import * as configs from '../src/repo/configs';
import * as keys from '../src/repo/productKeys';
import * as runs from '../src/repo/testRuns';
import * as tenants from '../src/repo/tenants';
import repoGolden from './golden/hostIoRepo.json';
import golden16 from './golden/hostIoRepo16.json';
import golden17 from './golden/hostIoRepo17.json';
import golden17b from './golden/hostIoRepo17b.json';
import golden17c from './golden/hostIoRepo17c.json';
import golden17d from './golden/hostIoRepo17d.json';
import golden17e from './golden/hostIoRepo17e.json';
import golden17f from './golden/hostIoRepo17f.json';
import golden17g from './golden/hostIoRepo17g.json';
import golden17h from './golden/hostIoRepo17h.json';
import * as releasesRepo from '../src/repo/releases';
import * as installReports from '../src/repo/installReports';
import * as links from '../src/repo/productLinks';
import * as watch from '../src/repo/watch';
import * as enroll from '../src/repo/enrollCodes';
import * as reports from '../src/repo/reports';
import * as heartbeats from '../src/repo/heartbeats';
import * as sites from '../src/repo/sites';
import * as selftest from '../src/repo/selftest';
import * as commands from '../src/repo/commands';
import * as audit from '../src/repo/audit';
import * as snaps from '../src/repo/schemaSnapshots';
import * as diag from '../src/repo/diagnostics';
import * as bench from '../src/repo/bench';
import * as agents from '../src/repo/agents';
import * as lanes from '../src/repo/lanes';
import * as holds from '../src/repo/holds';
import * as edge from '../src/repo/edgeCerts';
import { fakeD1 } from './d1';
import * as holdsSvc from '../src/services/holds';
import svcHolds from './golden/svcHolds.json';
import svcConfig from './golden/svcConfig.json';
import * as configSvc from '../src/services/config';
// repo wrappers whose last caller moved into the slice 19 service ops; the older goldens still pin their statements
const ioArgs = (d: unknown) => d as D1Database;
const legacyRepo = {
  insertTestRun: (d: unknown, r: runs.TestRunRow) => runIo(ioArgs(d), 'insertTestRun', r.suite, r.commit_sha, r.ran_at, r.received_at, r.ok, r.body).then((v) => JSON.parse(v) as number),
  listTestRuns: (d: unknown, suite: string, limit: number) => runIo(ioArgs(d), 'listTestRuns', suite, limit).then((v) => JSON.parse(v) as unknown),
  selftestHistory: (d: unknown, agentId: string) => runIo(ioArgs(d), 'selftestHistory', agentId).then((v) => JSON.parse(v) as unknown),
  getSurvey: (d: unknown, agentId: string) => runIo(ioArgs(d), 'getSurvey', agentId).then((v) => JSON.parse(v) as unknown),
  deleteRequirement: async (d: unknown, product: string) => (await runIo(ioArgs(d), 'deleteRequirement', product)) === '1',
};
// repo wrappers whose last caller moved into the admin and diagnostics service ops (slice 20); the older goldens still pin their statements
const legacyAttach = {
  writeAttach: async (d: unknown, w: { codeId: string; agentId: string; claim: boolean; expectedVersion: number | null; body: string | null; link?: { product: string; external_id: string; tenant_id: string; site_id: string | null }; now: number }) => {
    if (!w.claim && w.body === null && !w.link) return { ok: true, version: null };
    const results = JSON.parse(
      await runIo(ioArgs(d), 'writeAttach', w.codeId, w.agentId, w.claim ? '1' : '0', w.expectedVersion, w.body, w.link?.product ?? null, w.link?.external_id, w.link?.tenant_id, w.link?.site_id ?? null, w.now),
    ) as unknown[];
    const configAt = w.body === null ? -1 : w.claim ? 1 : 0;
    const version = configAt >= 0 ? ((results[configAt] as { version: number }[])[0]?.version ?? null) : null;
    if (w.claim) return { ok: results[0] === 1, version };
    return { ok: w.body === null || version !== null, version };
  },
  upsertProductLink: (d: unknown, l: { product: string; external_id: string; tenant_id: string; agent_id: string; site_id: string | null }, now: number, replaceOthers = false) =>
    runIo(ioArgs(d), 'upsertProductLink', l.product, l.external_id, l.tenant_id, l.agent_id, l.site_id, now, replaceOthers ? '1' : '0').then(() => undefined),
};
const legacy20 = {
  ensureSite: (d: unknown, tenantId: string, siteId: string, now: number) => runIo(ioArgs(d), 'ensureSite', tenantId, siteId, now).then(() => undefined),
  insertCode: (d: unknown, r: Record<string, string | number | null>) =>
    runIo(ioArgs(d), 'insertCode', r.id, r.code_hash, r.tenant_id, r.site_id, r.created_at, r.expires_at, r.config, r.minted_by).then(() => undefined),
  revokeAgent: async (d: unknown, id: string, now: number) => (await runIo(ioArgs(d), 'revokeAgent', id, now)) === '1',
  countDiagnosticsSince: async (d: unknown, agentId: string, since: number) => Number(await runIo(ioArgs(d), 'countDiagnosticsSince', agentId, since)),
  diagnosticsForCommand: async (d: unknown, commandId: string) => (await runIo(ioArgs(d), 'diagnosticsForCommand', commandId)) === '1',
};
import * as testRunsSvc from '../src/services/testRuns';
import * as sitesSvc from '../src/services/sites';
import * as selftestSvc from '../src/services/selftest';
import svcTestRuns from './golden/svcTestRuns.json';
import svcSites from './golden/svcSites.json';
import svcSelftest from './golden/svcSelftest.json';
import svcAdmin from './golden/svcAdmin.json';
import svcAttach from './golden/svcAttach.json';
import * as remoteAttachSvc from '../src/services/remoteAttach';
import * as attachSvc from '../src/services/attach';
import { HttpError } from '../src/lib/http';

// Digest from LEGACY_BODY in the TypeScript at 8c53f504 (pre-port), not from Rust.
it('legacy bench body matches the pre-port TypeScript; a missing template throws', () => {
  const s = call('script', 'bench_legacy');
  expect(`${createHash('sha256').update(s).digest('hex')}:${s.length}`).toBe(legacy.bench_legacy);
  expect(() => call('script', 'no-such-template')).toThrow(/no script template/);
});

// RT-3590 slice 15: the ported repo modules (rtAdopted, configs, tenants, testRuns, productKeys) replay a scenario captured
// from the original TS (b0b1642): same results and errors, same SQL and binds in order (query count), same final rows.
it('host-IO repo modules match the captured old TS', async () => {
  const db = fakeD1();
  db.raw.exec('PRAGMA foreign_keys = OFF'); // agents/tenants rows are not the subject
  const log: string[] = [];
  const d1 = {
    prepare: (sql: string) => (log.push(sql), { bind: (...p: unknown[]) => (p.length && log.push(JSON.stringify(p)), db.prepare(sql).bind(...p)) }),
    batch: (s: never[]) => (log.push('batch'), db.batch(s)),
  } as unknown as D1Database;
  const fns = { isAdopted, adoptAgent, ...configs, ...tenants, ...runs, ...legacyRepo, ...legacy20, ...keys } as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>;
  const out: unknown[] = [];
  for (const [name, ...args] of repoGolden.steps as [string, ...unknown[]][]) {
    out.push(await (fns[name] as (...a: unknown[]) => Promise<unknown>)(d1, ...args).then((v) => ({ v: v ?? null }), (e: Error) => ({ e: e.message })));
  }
  expect(out).toEqual(repoGolden.out);
  expect(log).toEqual(repoGolden.log);
  for (const [t, rows] of Object.entries(repoGolden.dump)) expect(db.raw.prepare(`SELECT * FROM ${t} ORDER BY 1, 2`).all(), t).toEqual(rows);
});

// RT-3590 slice 16: audit, schemaSnapshots, diagnostics, bench, agents, lanes, holds and edgeCerts replay a scenario captured
// from the original TS (4ed0f42): same results and errors, same SQL and binds in order (query count), same final rows.
it('host-IO repo modules, slice 16, match the captured old TS', async () => {
  const db = fakeD1();
  db.raw.exec('PRAGMA foreign_keys = OFF');
  const log: string[] = [];
  const d1 = {
    prepare: (sql: string) => (log.push(sql), { bind: (...p: unknown[]) => (p.length && log.push(JSON.stringify(p)), db.prepare(sql).bind(...p)), all: () => db.prepare(sql).all(), run: () => db.prepare(sql).run(), first: () => db.prepare(sql).first() }),
    batch: (s: never[]) => (log.push('batch'), db.batch(s)),
  } as unknown as D1Database;
  const fns: Record<string, (...a: unknown[]) => Promise<unknown>> = {};
  for (const m of [audit, snaps, diag, bench, agents, lanes, holds, edge]) {
    for (const [k, v] of Object.entries(m)) if (typeof v === 'function') fns[k] = v as never;
  }
  Object.assign(fns, legacy20);
  // repo wrappers whose last caller moved into the holds service ops (slice 18); the golden still pins their statements
  fns.addHold = (d, h, now) => {
    const r = h as holds.HoldRow;
    return runIo(d as D1Database, 'addHold', r.tenant_id, r.site_id, r.product, r.reason, now as number).then(() => undefined);
  };
  fns.removeHold = async (d, tenantId, siteId, product) => (await runIo(d as D1Database, 'removeHold', tenantId as string, siteId as string, product as string)) === '1';
  fns.removePause = async (d, product, version) => (await runIo(d as D1Database, 'removePause', product as string, version as string)) === '1';
  const out: unknown[] = [];
  for (const [name, ...args] of golden16.steps as [string, ...unknown[]][]) {
    if (name === '$exec') {
      db.raw.exec(args[0] as string);
      continue;
    }
    out.push(await (fns[name] as (...a: unknown[]) => Promise<unknown>)(d1, ...args).then((v) => ({ v: v ?? null }), (e: Error) => ({ e: e.message })));
  }
  const dump: Record<string, unknown[]> = {};
  for (const t of ['admin_audit', 'schema_snapshots', 'diagnostics', 'bench_bundles', 'agents', 'nonces', 'enroll_codes', 'release_allows', 'release_pauses', 'tenant_holds', 'edge_certs']) dump[t] = db.raw.prepare(`SELECT * FROM ${t} ORDER BY 1, 2`).all();
  expect(out).toEqual(golden16.out);
  expect(log).toEqual(golden16.log);
  for (const [t, rows] of Object.entries(golden16.dump)) expect(dump[t], t).toEqual(rows);
});

// RT-3590 slice 17: ported repo modules replay a scenario captured from the original TS (selftest/commands 0a15180; the
// edgeCerts setDnsIp/saveCert/setCommand/liveEdgeCerts cases 4ed0f42): same results and errors, same SQL and binds in order
// (query count), same final rows.
async function replay17(golden: { steps: unknown[][]; out: unknown[]; log: string[]; dump: Record<string, unknown[]> }, mods: object[], tables: string[], capture?: string) {
  const db = fakeD1();
  db.raw.exec('PRAGMA foreign_keys = OFF');
  const log: string[] = [];
  const d1 = {
    prepare: (sql: string) => (log.push(sql), { bind: (...p: unknown[]) => (p.length && log.push(JSON.stringify(p)), db.prepare(sql).bind(...p)), all: () => db.prepare(sql).all(), run: () => db.prepare(sql).run(), first: (col?: string) => db.prepare(sql).first(col as string) }),
    batch: (s: never[]) => (log.push('batch'), db.batch(s)),
  } as unknown as D1Database;
  const fns: Record<string, (...a: unknown[]) => Promise<unknown>> = {};
  for (const m of mods) {
    for (const [k, v] of Object.entries(m)) if (typeof v === 'function') fns[k] = v as never;
  }
  const out: unknown[] = [];
  for (const [name, ...args] of golden.steps as [string, ...unknown[]][]) {
    if (name === '$exec') {
      db.raw.exec(args[0] as string);
      continue;
    }
    out.push(await (fns[name] as (...a: unknown[]) => Promise<unknown>)(d1, ...args.map((a) => a ?? undefined)).then((v) => ({ v: v ?? null }), (e: Error) => ({ e: e.message })));
  }
  const dump: Record<string, unknown[]> = {};
  for (const t of tables) dump[t] = db.raw.prepare(`SELECT * FROM ${t} ORDER BY 1, 2`).all();
  if (capture) (await import('node:fs')).writeFileSync(capture, JSON.stringify({ steps: golden.steps, out, log, dump }, null, 1) + '\n');
  expect(out).toEqual(golden.out);
  expect(log).toEqual(golden.log);
  for (const [t, rows] of Object.entries(golden.dump)) expect(dump[t], t).toEqual(rows);
}

it('host-IO repo modules, slice 17 (selftest, commands, edge certs), match the captured old TS', () =>
  replay17(golden17, [selftest, legacyRepo, commands, edge], ['selftest_runs', 'commands', 'edge_certs']));

it('host-IO repo modules, slice 17 (heartbeats, sites), match the captured old TS', () =>
  replay17(golden17b, [heartbeats, sites, legacyRepo], ['heartbeats', 'agent_modules', 'agent_versions', 'agents', 'agent_surveys', 'site_requirements'] ));

it('host-IO repo modules, slice 17 (reports), match the captured old TS', () =>
  replay17(golden17c, [reports], ['reports', 'report_versions']));

it('host-IO repo modules, slice 17 (enrollCodes), match the captured old TS', () =>
  replay17(golden17d, [enroll, legacy20], ['enroll_codes', 'agents', 'configs', 'product_links']/*CAPd*/));

it('host-IO repo modules, slice 17 (watch), match the captured old TS', () =>
  replay17(golden17e, [watch], ['site_canaries', 'release_watch']/*CAPe*/));

it('host-IO repo modules, slice 17 (productLinks), match the captured old TS', () =>
  replay17(golden17f, [links, legacyAttach], ['enroll_codes', 'configs', 'product_links']/*CAPf*/));

it('host-IO repo modules, slice 17 (installReports), match the captured old TS', () =>
  replay17(golden17g, [installReports], ['install_reports', 'install_failures', 'install_report_rate']/*CAPg*/));

it('host-IO repo modules, slice 17 (releases), match the captured old TS', () =>
  replay17(golden17h, [releasesRepo], ['releases', 'promotions']));

// RT-3590 slice 18: a service ported to a multi-step io op replays a scenario captured from the original TS service (6d3c89c):
// same results and thrown errors (class, status, message), same SQL and binds in order, same final rows.
const svc = (m: object, dbArg = false) =>
  Object.fromEntries(
    Object.entries(m)
      .filter(([, f]) => typeof f === 'function')
      .map(([k, f]) => [k, (d: D1Database, ...a: unknown[]) => (f as (...x: unknown[]) => Promise<unknown>)(dbArg ? d : { DB: d }, ...a).catch((e: Error & { status?: number }) => ({ e: e.message, c: e.constructor.name, s: e.status ?? null }))]),
  );

it('services, slice 18 (holds), match the captured old TS', () => replay17(svcHolds, [svc(holdsSvc)], ['release_pauses', 'tenant_holds', 'release_watch']));

it('services, slice 18 (config), match the captured old TS', () => replay17(svcConfig, [svc(configSvc, true)], ['configs']));

it('services, slice 19 (testRuns), match the captured old TS', () => replay17(svcTestRuns, [svc(testRunsSvc)], ['test_runs']));

it('services, slice 19 (sites), match the captured old TS', () => replay17(svcSites, [svc(sitesSvc), sites], ['agent_surveys', 'site_requirements']));

it('services, slice 19 (selftest), match the captured old TS', () => replay17(svcSelftest, [svc(selftestSvc), selftest], ['selftest_runs']));

// RT-3590 slice 20: the admin and diagnostics services are Rust ops now; the golden is what the TypeScript did (captured before the port).
// The 429 extras ride in the message so the golden pins them too.
const adminSvc = {
  adminCreateCode: (db: D1Database, ...a: (string | number | null)[]) => runIo(db, 'adminCreateCode', ...a).then(() => undefined),
  adminRevoke: (db: D1Database, ...a: (string | number | null)[]) => runIo(db, 'adminRevoke', ...a).then(() => undefined),
  adminEnqueue: (db: D1Database, ...a: (string | number | null)[]) => runIo(db, 'adminEnqueue', ...a).then(() => undefined),
  diagGate: (db: D1Database, ...a: (string | number | null)[]) =>
    runIo(db, 'diagGate', ...a).catch((e: unknown) => {
      if (e instanceof HttpError && Object.keys(e.extra).length) throw new HttpError(e.status, `${e.message}|${JSON.stringify(e.extra)}`);
      throw e;
    }),
};

it('services, slice 20 (admin, diagnostics), match the captured old TS', () => replay17(svcAdmin, [svc(adminSvc, true)], ['enroll_codes', 'sites', 'agents', 'commands']));

// RT-3590 slice 21: remote attach and attach are Rust ops now; the golden is what the TypeScript did (captured before the port).
// Ids come from the step's 'now' (the Rust ops take them as arguments), and the extras of an HttpError ride in the message.
vi.mock('../src/lib/crypto', async (orig) => ({ ...(await orig<object>()), uuidv7: (ms?: number) => `id-${Math.floor((ms ?? 0) / 1000)}` }));
const withExtras = (f: (...a: never[]) => Promise<unknown>) => (...a: never[]) =>
  f(...a).catch((e: unknown) => {
    if (e instanceof HttpError && Object.keys(e.extra).length) throw new HttpError(e.status, `${e.message}|${JSON.stringify(e.extra)}`);
    throw e;
  });
const attachFns = Object.fromEntries(
  [remoteAttachSvc.remoteAttach, remoteAttachSvc.remoteDetach, remoteAttachSvc.afterAttach, attachSvc.attach].map((f) => [f.name, withExtras(f as never)]),
);
it('services, slice 21 (remote attach, attach), match the captured old TS', () =>
  replay17(svcAttach as never, [svc({ ...attachFns, reset: async () => undefined })], ['commands', 'configs', 'product_links', 'enroll_codes', 'admin_audit'], process.env.CAPTURE21));
