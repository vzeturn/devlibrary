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
