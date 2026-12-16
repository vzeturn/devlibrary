import { manifest as manifestSchema } from '../domain/schemas';
import { HttpError, parseJson, validate } from '../lib/http';
import { callPacked } from './hubCore';
import type { ContentfulStatusCode } from 'hono/utils/http-status';

/** What the install op (crates/dl-hub-core `install_route`) says to send: tag and tab fields, then the body. */
export interface Answer {
  tag: string;
  f: string[];
  body: string;
}

/**
 * Asks the op for one install route. `manifest` is the stored text the op reads (`''` when there is no row); the last
 * part is the "trusted" flag. A manifest the op cannot judge ("D") goes through the schema, which throws the exact 400;
 * one it passes is asked again trusted.
 */
export function decide(parts: unknown[], manifest = ''): Answer {
  let out = callPacked('install', [...parts, 0]);
  if (out === 'D') {
    validate(manifestSchema, parseJson(manifest));
    out = callPacked('install', [...parts, 1]);
  }
  const nl = out.indexOf('\n');
  const [tag, ...f] = (nl < 0 ? out : out.slice(0, nl)).split('\t');
  if (tag === 'E') throw new HttpError(Number(f[0]) as ContentfulStatusCode, f[1] ?? '', JSON.parse(f[2] ?? '{}') as Record<string, unknown>);
  if (!tag || !'BHROP'.includes(tag)) throw new Error(`hub-core: install route undecided (${tag})`);
  return { tag, f, body: nl < 0 ? '' : out.slice(nl + 1) };
}
