import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./coverage-gaps.mjs', import.meta.url));
const cell = (object, status, feature, extra = {}) => ({ object, status, feature, missing_columns: [], ...extra });
const run = (sites) => JSON.parse(execFileSync('node', [script], { input: JSON.stringify({ sites }) }).toString());

test('one batch per project; optional objects are explained, never gaps (RT-1573)', () => {
  const out = run([
    { agent_id: 'a', cells: [cell('P.dbo.A', 'missing', 'pda-sync:x'), cell('P.dbo.B', 'missing', 'pda-sync:y'), cell('F.dbo.C', 'missing', 'pms:z'), cell('P.dbo.Opt', 'optional_absent', 'pda-sync:x', { reason: 'by design' })] },
    { agent_id: 'b', cells: [cell('P.dbo.A', 'missing', 'pda-sync:x'), cell('P.dbo.Opt', 'optional_absent', 'pda-sync:x', { reason: 'by design' })] },
  ]);
  assert.equal(out.gaps.length, 3);
  assert.deepEqual(out.batches.map((b) => b.marker), ['[schema-gap-batch:pda-order]', '[schema-gap-batch:smile-pms]']);
  assert.deepEqual(out.batches[0].objects, ['P.dbo.A', 'P.dbo.B']);
  assert.deepEqual(out.explained.map((e) => [e.object, e.sites]), [['P.dbo.Opt', 2]]);
  assert.ok(!out.gaps.some((g) => g.object === 'P.dbo.Opt'));
});

test('no gaps gives no batches', () => {
  assert.deepEqual(run([{ agent_id: 'a', cells: [cell('P.dbo.A', 'present', 'pda-sync:x')] }]).batches, []);
});
