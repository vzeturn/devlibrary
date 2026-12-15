import { createHash } from 'node:crypto';
import { expect, it } from 'vitest';
import golden from './golden/benchScripts.json';
import { benchScript } from '../src/install/benchScript';

const steps = [
  { setup: 'dl-agent', args: ['install', '--code', "it's"], env: { A: 'x', B: '{{SQL_SERVER}}' } },
  { setup: 'mod ‘q’', args: [], env: {} },
];
const fixups = [
  { name: 'f1', database: 'DB1', sql_inline: 'SELECT 1; -- é' },
  { database: 'DB2', sql_url: 'https://x.test/a.sql', sha256: 'ab' },
];
const cases: Record<string, unknown>[] = [];
for (const rl of [false, true]) for (const sp of [false, true]) for (const sg of [false, true]) for (const full of [false, true]) {
  cases.push({ hub: "https://hub.test", label: full ? "L'abel" : 'l', tenant_id: 't1', site_id: 's1', expires_at: 1800000000, code: 'ABCD-1234',
    steps: full ? steps : [], sql_databases: full ? ['A', "B'"] : [], sql_fixups: full ? fixups : [], sql_names: full ? ['A', 'B'] : [],
    sql_parts: sp, remove_legacy: rl, sql_grant_service: sg, ...(full ? { sql_grant_create: ['SMILE_PICTURE'] } : {}) });
}

// RT-3590: the bench template moved to Rust; digests were captured from the TypeScript it replaced.
it('bench scripts are byte-identical to the TypeScript original', () => {
  const got: Record<string, string> = {};
  cases.forEach((c, i) => {
    const s = benchScript(c as never);
    got['bench ' + i] = `${createHash('sha256').update(s).digest('hex')}:${s.length}`;
  });
  expect(got).toEqual(golden);
});
