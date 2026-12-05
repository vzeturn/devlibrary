import test from 'node:test';
import assert from 'node:assert/strict';
import { parsePerf, lowest, compare, ratchet } from './check.mjs';

const budgets = { metrics: { a: { budget: 10, unit: 'ms', group: 'core' }, b: { budget: 5, unit: 'us', group: 'e2e' } } };

test('parses PERF lines and keeps the lowest of several runs', () => {
  const r1 = parsePerf('noise\nPERF a=12.5 ms\nPERF b=1.0 us\n');
  const r2 = parsePerf('PERF a=8.25 ms\n');
  assert.deepEqual(lowest([r1, r2]).a, { value: 8.25, unit: 'ms' });
  assert.equal(lowest([r1, r2]).b.value, 1);
});

test('a metric over budget or missing fails; the group filter narrows', () => {
  const rows = compare(budgets, parsePerf('PERF a=11 ms\n'));
  assert.deepEqual(rows.map((r) => r.status), ['OVER', 'missing']);
  assert.deepEqual(compare(budgets, parsePerf('PERF a=9 ms\n'), 'core').map((r) => r.status), ['ok']);
});

test('ratchet lowers a budget and never raises one', () => {
  const next = ratchet(budgets, parsePerf('PERF a=2 ms\nPERF b=9 us\n'));
  assert.equal(next.metrics.a.budget, 5);
  assert.equal(next.metrics.b.budget, 5);
  assert.equal(budgets.metrics.a.budget, 10);
});
