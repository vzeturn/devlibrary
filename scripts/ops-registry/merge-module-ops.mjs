#!/usr/bin/env node
// RT-2055 R2: merges the ops a module registers (rendered by the module's own test) into the one op registry.
//   DL_DUMP_MODULE_OPS=/tmp/einvoice-ops.json cargo test -p dl-agent-einvoice --test registry_ops
//   node scripts/ops-registry/merge-module-ops.mjs /tmp/einvoice-ops.json
// Writes crates/dl-agent-pms/assets/ops-registry.json: `module_ops` (ops a module runs through the executor, never in
// a hello and never in registry_hash) and one profile per module `azolo-<module>` ({module, ops}). Entries of other
// modules stay as they are. RT-2017 R5: an optional second argument names the profile when the cloud is not named
// after the module (pda-sync serves azolo-pda-order):
//   node scripts/ops-registry/merge-module-ops.mjs /tmp/pda-sync-ops.json azolo-pda-order
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const path = join(root, 'crates/dl-agent-pms/assets/ops-registry.json');
const reg = JSON.parse(readFileSync(path, 'utf8'));
const ops = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const module = ops[0].module;
if (!ops.every((o) => o.module === module)) throw new Error('one module per dump');

const kept = (reg.module_ops ?? []).filter((o) => o.module !== module);
const profileName = process.argv[3] ?? 'azolo-' + module;
if (!/^azolo-[a-z][a-z-]*$/.test(profileName)) throw new Error('profile must be azolo-<name>');
const profiles = { ...reg.profiles, [profileName]: { module, ops: ops.map((o) => o.name) } };
const out = {};
for (const [k, v] of Object.entries(reg)) {
  if (k === 'module_ops') continue;
  if (k === 'profiles') out.profiles = profiles;
  else if (k === 'meta') {
    out.module_ops = [...kept, ...ops];
    out.meta = v;
  } else out[k] = v;
}
writeFileSync(path, JSON.stringify(out, null, 2) + '\n');
console.log(`module_ops: ${out.module_ops.length} (${ops.length} of ${module})`);
