import type { Channel, Env } from '../env';
import { decide, type Answer } from '../wasm/installRoute';
import { getRelease, latestRelease } from '../repo/releases';

/** A release by version: on `channel`, else on the other one (a version pin names no channel). */
async function releaseOf(env: Env, product: string, version: string, channel: Channel): Promise<{ manifest: string; channel: Channel } | null> {
  for (const c of channel === 'stable' ? (['stable', 'canary'] as const) : (['canary', 'stable'] as const)) {
    const row = await getRelease(env.DB, product, version, c);
    if (row) return { manifest: row.manifest, channel: c };
  }
  return null;
}

/** `info`: the installer's `key=value` lines (PowerShell 2.0 has no JSON); the op reads the manifest and decides. */
export async function installInfo(env: Env, product: string, channel: Channel, target: string, now: number, version?: string): Promise<Answer> {
  const row = version ? await releaseOf(env, product, version, channel) : await latestRelease(env.DB, product, channel);
  return decide(['info', product, target, now, version ? 1 : 0, row ? 1 : 0, row ? row.channel : '', row?.manifest ?? ''], row?.manifest);
}

/** `download`: a redirect, an R2 object, or an error. */
export async function download(env: Env, origin: string, product: string, channel: Channel, version: string, target: string): Promise<Answer> {
  const row = await getRelease(env.DB, product, version, channel);
  return decide(['download', origin, product, version, target, row ? 1 : 0, row?.manifest ?? ''], row?.manifest);
}

/** The signed manifest of one release, as published: the installer has the downloaded build check its Ed25519 signature (`dl-agent verify-self`) before it runs it. */
export async function releaseManifest(env: Env, product: string, channel: Channel, version: string): Promise<{ answer: Answer; text: string }> {
  const row = await getRelease(env.DB, product, version, channel);
  return { answer: decide(['manifest', row ? 1 : 0]), text: row?.manifest ?? '' };
}
