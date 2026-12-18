import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import legacy from './golden/benchLegacyBody.json';
import { call } from '../src/wasm/hubCore';
import { adoptAgent, isAdopted } from '../src/repo/rtAdopted';
import * as configs from '../src/repo/configs';
import * as keys from '../src/repo/productKeys';
import * as runs from '../src/repo/testRuns';
import * as tenants from '../src/repo/tenants';
import repoGolden from './golden/hostIoRepo.json';
import golden16 from './golden/hostIoRepo16.json';
import golden17 from './golden/hostIoRepo17.json';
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
  const fns = { isAdopted, adoptAgent, ...configs, ...tenants, ...runs, ...keys } as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>;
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

// RT-3590 slice 17: selftest and commands replay a scenario captured from the original TS (0a15180), and the edgeCerts
// setDnsIp, saveCert, setCommand and liveEdgeCerts cases (each at least twice) from the slice 15 TS (4ed0f42): same
// results and errors, same SQL and binds in order (query count), same final rows.
it('host-IO repo modules, slice 17, match the captured old TS', async () => {
  const db = fakeD1();
  db.raw.exec('PRAGMA foreign_keys = OFF');
  const log: string[] = [];
  const d1 = {
    prepare: (sql: string) => (log.push(sql), { bind: (...p: unknown[]) => (p.length && log.push(JSON.stringify(p)), db.prepare(sql).bind(...p)), all: () => db.prepare(sql).all(), run: () => db.prepare(sql).run(), first: () => db.prepare(sql).first() }),
    batch: (s: never[]) => (log.push('batch'), db.batch(s)),
  } as unknown as D1Database;
  const fns: Record<string, (...a: unknown[]) => Promise<unknown>> = {};
  for (const m of [selftest, commands, edge]) {
    for (const [k, v] of Object.entries(m)) if (typeof v === 'function') fns[k] = v as never;
  }
  const out: unknown[] = [];
  for (const [name, ...args] of golden17.steps as [string, ...unknown[]][]) {
    if (name === '$exec') {
      db.raw.exec(args[0] as string);
      continue;
    }
    out.push(await (fns[name] as (...a: unknown[]) => Promise<unknown>)(d1, ...args.map((a) => a ?? undefined)).then((v) => ({ v: v ?? null }), (e: Error) => ({ e: e.message })));
  }
  const dump: Record<string, unknown[]> = {};
  for (const t of ['selftest_runs', 'commands', 'edge_certs']) dump[t] = db.raw.prepare(`SELECT * FROM ${t} ORDER BY 1, 2`).all();
  expect(out).toEqual(golden17.out);
  expect(log).toEqual(golden17.log);
  for (const [t, rows] of Object.entries(golden17.dump)) expect(dump[t], t).toEqual(rows);
});
