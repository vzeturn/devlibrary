import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import legacy from './golden/benchLegacyBody.json';
import { adoptAgent, isAdopted } from '../src/repo/rtAdopted';
import { call } from '../src/wasm/hubCore';
import { fakeD1 } from './d1';

// Digest from LEGACY_BODY in the TypeScript at 8c53f504 (pre-port), not from Rust.
it('legacy bench body matches the pre-port TypeScript; a missing template throws', () => {
  const s = call('script', 'bench_legacy');
  expect(`${createHash('sha256').update(s).digest('hex')}:${s.length}`).toBe(legacy.bench_legacy);
  expect(() => call('script', 'no-such-template')).toThrow(/no script template/);
});

// RT-3590 slice 15: host-IO golden against the original rtAdopted.ts SQL, recording every bound statement.
it('host-IO rtAdopted matches the old TS in results, SQL, binds and query count', async () => {
  const rec = (db: ReturnType<typeof fakeD1>) => {
    const log: string[] = [];
    const d1 = { prepare: (sql: string) => ({ bind: (...p: unknown[]) => (log.push(JSON.stringify([sql, p])), db.prepare(sql).bind(...p)) }) } as unknown as D1Database;
    return { d1, log };
  };
  const oldIs = async (d: D1Database, id: string) => (await d.prepare('SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1').bind(id).first()) !== null;
  const oldAdopt = (d: D1Database, id: string, by: string, now: number) =>
    d.prepare('INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at) VALUES (?1, ?2, ?3) ON CONFLICT (agent_id) DO NOTHING').bind(id, by, now).run();
  const [a, b] = [fakeD1(), fakeD1()];
  for (const x of [a, b]) x.raw.exec('PRAGMA foreign_keys = OFF'); // agents rows are not the subject
  const [ra, rb] = [rec(a), rec(b)];
  const ids = ['a-1', 'a-2', "x'y", 'ünï\u0000\n"q"', ''];
  for (const [i, id] of ids.entries()) {
    expect(await isAdopted(rb.d1, id)).toBe(await oldIs(ra.d1, id));
    await adoptAgent(rb.d1, id, `u${i}`, 1_700_000_000 + i);
    await oldAdopt(ra.d1, id, `u${i}`, 1_700_000_000 + i);
    await adoptAgent(rb.d1, id, 'other', 5); // conflict: DO NOTHING
    await oldAdopt(ra.d1, id, 'other', 5);
    expect([await isAdopted(rb.d1, id), await oldIs(ra.d1, id)]).toEqual([true, true]);
  }
  expect(rb.log).toEqual(ra.log); // same statements, order and count: no N+1
  expect(rb.log.length).toBe(ids.length * 4);
  const rows = (d: typeof a) => d.raw.prepare('SELECT * FROM rt_adopted_agents ORDER BY agent_id').all();
  expect(rows(b)).toEqual(rows(a));
});
