#!/usr/bin/env node
// RT-2055 task P3: one command regenerates the op copies of the three clouds from this repo's op registry.
//   node scripts/ops-registry/sync-clouds.mjs                 write the copies (registry at origin/main)
//   node scripts/ops-registry/sync-clouds.mjs --ref <git-ref>  pin another commit
//   node scripts/ops-registry/sync-clouds.mjs --check          regenerate in memory, fail when a cloud differs
//   --clouds <dir,dir,...>   cloud checkouts (default: ../azolo-pms,../azolo-pur,../azolo-bo next to this repo)
// Each cloud's own tools/sync-ops-registry.mjs does the writing (registry copy, ops-manifest.json cut to its
// profile, ops-manifest.source.json with this commit and the registry sha256); this script resolves the ref to a
// commit, hashes crates/dl-agent-pms/assets/ops-registry.json at that commit and passes both as the pin. The
// clouds' CI then checks the copies offline (tools/sync-ops-registry.mjs --check). Commit the result in each
// cloud repo with a PR; the copies hold no runtime code path unless the profile's names or aliases change.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const REGISTRY_PATH = 'crates/dl-agent-pms/assets/ops-registry.json';
const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

function arg(name) {
  const i = process.argv.indexOf(name);
  return i < 0 ? null : (process.argv[i + 1] ?? null);
}

const ref = arg('--ref') ?? 'origin/main';
const check = process.argv.includes('--check');
const clouds = (arg('--clouds') ?? '../azolo-pms,../azolo-pur,../azolo-bo')
  .split(',')
  .map((d) => resolve(root, d));

const commit = execFileSync('git', ['-C', root, 'rev-parse', ref + '^{commit}'], { encoding: 'utf8' }).trim();
const buf = execFileSync('git', ['-C', root, 'show', commit + ':' + REGISTRY_PATH], { maxBuffer: 64 * 1024 * 1024 });
const sha = createHash('sha256').update(buf).digest('hex');
console.log('devlibrary ' + commit.slice(0, 12) + ' (' + ref + '), registry sha256 ' + sha.slice(0, 12));

let failed = 0;
for (const dir of clouds) {
  const tool = join(dir, 'tools', 'sync-ops-registry.mjs');
  if (!existsSync(tool)) {
    console.error(dir + ': no tools/sync-ops-registry.mjs');
    failed++;
    continue;
  }
  const args = [tool, '--git', root + '@' + commit, '--sha256', sha];
  if (check) args.push('--verify');
  try {
    const out = execFileSync('node', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    console.log(dir + ': ' + out.trim());
  } catch (e) {
    console.error(dir + ': ' + String(e.stderr || e.message).trim());
    failed++;
  }
}
if (failed) process.exit(1);
