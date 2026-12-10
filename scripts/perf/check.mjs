// Compares PERF lines with docs/perf/dl-agent-budgets.json.
//   node scripts/perf/check.mjs [--group core|e2e|all] [--ratchet] <perf output file>...
// With several files the lowest value per metric counts (timing noise only ever adds time).
// Exit 1 when a metric is over its budget. --ratchet rewrites the budgets file with
// lower budgets (2.5x the measured value) where the measurement allows; it never raises one.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const HEADROOM = 2.5;

export function parsePerf(text) {
  const out = {};
  for (const m of text.matchAll(/^PERF ([a-z0-9_]+)=(-?[0-9.]+) (\S+)\s*$/gm)) out[m[1]] = { value: Number(m[2]), unit: m[3] };
  return out;
}

export function lowest(runs) {
  const best = {};
  for (const run of runs) for (const [k, v] of Object.entries(run)) if (!best[k] || v.value < best[k].value) best[k] = v;
  return best;
}

export function compare(budgets, measured, group = 'all') {
  const rows = [];
  for (const [name, b] of Object.entries(budgets.metrics)) {
    if (group !== 'all' && b.group !== group) continue;
    const m = measured[name];
    if (!m) { rows.push({ name, status: 'missing', budget: b.budget, unit: b.unit }); continue; }
    rows.push({ name, status: m.value <= b.budget ? 'ok' : 'OVER', value: m.value, budget: b.budget, unit: b.unit });
  }
  return rows;
}

export function ratchet(budgets, measured) {
  const next = structuredClone(budgets);
  for (const [name, b] of Object.entries(next.metrics)) {
    const m = measured[name];
    if (!m) continue;
    const lower = Number((m.value * HEADROOM).toPrecision(2));
    if (lower < b.budget) b.budget = lower;
  }
  return next;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  let group = 'all';
  let doRatchet = false;
  const files = [];
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--group') group = args[++i];
    else if (args[i] === '--ratchet') doRatchet = true;
    else files.push(args[i]);
  }
  const path = new URL('../../docs/perf/dl-agent-budgets.json', import.meta.url);
  const budgets = JSON.parse(readFileSync(path, 'utf8'));
  const measured = lowest(files.map((f) => parsePerf(readFileSync(f, 'utf8'))));
  const rows = compare(budgets, measured, group);
  for (const r of rows) console.log(`${r.status.padEnd(7)} ${r.name.padEnd(40)} ${r.value ?? '-'} / ${r.budget} ${r.unit}`);
  if (doRatchet) {
    writeFileSync(path, JSON.stringify(ratchet(budgets, measured), null, 2) + '\n');
    console.log('budgets ratcheted down where the measurement allowed');
  }
  const bad = rows.filter((r) => r.status === 'OVER' || r.status === 'missing');
  if (bad.length) {
    console.error(`perf check FAILED: ${bad.map((r) => r.name + ' ' + r.status).join(', ')}`);
    process.exit(1);
  }
  console.log('perf check ok');
}
