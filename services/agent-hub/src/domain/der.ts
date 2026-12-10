// The few DER reads the hub needs: a PKCS#10 request (RFC 2986) and a certificate's key and expiry.

export interface Node {
  tag: number;
  /** The value bytes. */
  body: Uint8Array;
  /** Tag, length and value. */
  raw: Uint8Array;
}

export class DerError extends Error {}

/** Every element of `bytes`, which must hold whole elements and nothing else. */
export function elements(bytes: Uint8Array): Node[] {
  const out: Node[] = [];
  let i = 0;
  while (i < bytes.length) {
    const tag = bytes[i]!;
    let len = bytes[i + 1];
    let head = 2;
    if (len === undefined) throw new DerError('truncated');
    if (len & 0x80) {
      const count = len & 0x7f;
      if (count < 1 || count > 3 || i + 2 + count > bytes.length) throw new DerError('bad length');
      len = 0;
      for (let k = 0; k < count; k++) len = len * 256 + bytes[i + 2 + k]!;
      head += count;
    }
    const end = i + head + len;
    if (end > bytes.length) throw new DerError('truncated');
    out.push({ tag, body: bytes.subarray(i + head, end), raw: bytes.subarray(i, end) });
    i = end;
  }
  return out;
}

/** The element at `index`, which must carry `tag`. */
export function at(nodes: Node[], index: number, tag: number): Node {
  const n = nodes[index];
  if (!n || n.tag !== tag) throw new DerError(`expected tag ${tag} at ${index}`);
  return n;
}

export const SEQUENCE = 0x30;

/** The single SEQUENCE that `bytes` is. */
export function sequence(bytes: Uint8Array): Node[] {
  const top = elements(bytes);
  if (top.length !== 1) throw new DerError('trailing data');
  return elements(at(top, 0, SEQUENCE).body);
}

export function pemToDer(pem: string, label: string): Uint8Array {
  const m = new RegExp(`-----BEGIN ${label}-----([A-Za-z0-9+/=\\s]+)-----END ${label}-----`).exec(pem);
  if (!m) throw new DerError(`no PEM block ${label}`);
  return fromBase64(m[1]!.replace(/\s+/g, ''));
}

export function fromBase64(text: string): Uint8Array {
  try {
    return Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
  } catch {
    throw new DerError('bad base64');
  }
}

export function toBase64(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes));
}

/** The leaf (first) certificate of a PEM chain: its public key (base64 SPKI) and expiry (unix seconds). */
export function leafCert(chainPem: string): { spki: string; notAfter: number } {
  const tbs = elements(at(sequence(pemToDer(chainPem, 'CERTIFICATE')), 0, SEQUENCE).body);
  const base = tbs[0]?.tag === 0xa0 ? 1 : 0; // [0] version is optional
  const validity = elements(at(tbs, base + 3, SEQUENCE).body);
  const spki = at(tbs, base + 5, SEQUENCE);
  const notAfter = validity[1];
  if (!notAfter) throw new DerError('no notAfter');
  return { spki: toBase64(spki.raw), notAfter: time(notAfter) };
}

/** UTCTime (YYMMDDHHMMSSZ) or GeneralizedTime (YYYYMMDDHHMMSSZ). */
function time(n: Node): number {
  const text = new TextDecoder().decode(n.body);
  const full = n.tag === 0x17 ? (Number(text.slice(0, 2)) < 50 ? '20' : '19') + text : text;
  const m = /^(\d{4})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})Z$/.exec(full);
  if (!m || (n.tag !== 0x17 && n.tag !== 0x18)) throw new DerError('bad time');
  const [, y, mo, d, h, mi, s] = m.map(Number) as number[];
  return Date.UTC(y!, mo! - 1, d!, h!, mi!, s!) / 1000;
}
