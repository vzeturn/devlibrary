import { manifest as manifestSchema } from '../domain/schemas';
import { HttpError, parseJson, validate } from '../lib/http';
import { callPacked } from './hubCore';
import type { ContentfulStatusCode } from 'hono/utils/http-status';

/** What the install op (crates/dl-hub-core `install_route`) says to send: tag and tab fields, then the body. */
export interface Answer {
  tag: 'B' | 'H' | 'R' | 'O' | 'P';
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
  const head = (nl < 0 ? out : out.slice(0, nl)).split('\t');
  const tag = head[0];
  if (tag === 'E') throw new HttpError(Number(head[1]) as ContentfulStatusCode, head[2] ?? '', JSON.parse(head[3] ?? '{}') as Record<string, unknown>);
  if (tag !== 'B' && tag !== 'H' && tag !== 'R' && tag !== 'O' && tag !== 'P') throw new Error(`hub-core: install route undecided (${tag})`);
  return { tag, f: head.slice(1), body: nl < 0 ? '' : out.slice(nl + 1) };
}
