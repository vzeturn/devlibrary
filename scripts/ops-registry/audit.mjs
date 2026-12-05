#!/usr/bin/env node
// RT-2055: measures the op registry (ADR 0013) so "fewer ops" is a number, not a feeling.
//   node scripts/ops-registry/audit.mjs            print the figures
//   node scripts/ops-registry/audit.mjs --check    fail when a ratchet moves the wrong way
// Counts: active registry ops, module ops, total, per family, identical-body groups, column-subset groups
// (same target db, same table, same where; one op's columns a subset of the other's; read ops, one select each).
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const REGISTRY_ONLY = new Set(['name', 'manifest_name', 'manifest_index', 'family', 'area', 'verb', 'sub', 'status', 'into']);
// Ratchets: these only go down. Raise the number only with a reviewed reason in the PR.
export const RATCHET = { identicalBodyGroups: 0, columnSubsetGroups: 0 };

const bodyKey = (o) => JSON.stringify(Object.fromEntries(Object.entries(o).filter(([k]) => !REGISTRY_ONLY.has(k))));
const one = (o) => (o.kind === 'read' && o.calls.length === 1 && o.calls[0].select ? o.calls[0].select : null);

export function audit(reg) {
  const byFam = (list) => list.reduce((m, o) => ((m[o.family] = (m[o.family] || 0) + 1), m), {});
  const groups = new Map();
  for (const o of reg.ops) groups.set(bodyKey(o), [...(groups.get(bodyKey(o)) || []), o.name]);
  const identical = [...groups.values()].filter((g) => g.length > 1);
  const subset = [];
  for (const a of reg.ops) {
    const sa = one(a);
    if (!sa) continue;
    for (const b of reg.ops) {
      const sb = one(b);
      if (a === b || !sb || a.target_db !== b.target_db || sa.table !== sb.table) continue;
      if (JSON.stringify(sa.where) !== JSON.stringify(sb.where)) continue;
      const B = new Set(sb.columns);
      if (new Set(sa.columns).size <= B.size && sa.columns.every((c) => B.has(c))) subset.push([a.name, b.name]);
    }
  }
  return {
    activeRegistryOps: reg.ops.length,
    moduleOps: reg.module_ops.length,
    total: reg.ops.length + reg.module_ops.length,
    retired: reg.retired.length,
    aliases: reg.aliases.length,
    registryByFamily: byFam(reg.ops),
    moduleByFamily: byFam(reg.module_ops),
    identicalBodyGroups: identical.length,
    columnSubsetGroups: subset.length,
    identical,
    subset,
  };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const reg = JSON.parse(readFileSync(join(root, 'crates/dl-agent-pms/assets/ops-registry.json'), 'utf8'));
  const r = audit(reg);
  console.log(JSON.stringify(r, null, 2));
  if (process.argv.includes('--check')) {
    const bad = Object.entries(RATCHET).filter(([k, v]) => r[k] > v);
    for (const [k, v] of bad) console.error(`ratchet: ${k} = ${r[k]} > ${v}`);
    if (bad.length) process.exit(1);
  }
}
