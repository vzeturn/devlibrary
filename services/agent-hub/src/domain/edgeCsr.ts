// The gate in front of ACME: a request is signed only for the one name the hub expects.
import { at, DerError, elements, pemToDer, SEQUENCE, sequence, toBase64, type Node } from './der';

export const EDGE_DOMAIN = 'lan.azolo.vn';

export interface EdgeCsr {
  der: Uint8Array;
  /** base64 SubjectPublicKeyInfo */
  spki: string;
}

export class CsrRefused extends Error {}

// OID value bytes.
const OID_EC_PUBLIC_KEY = '2a8648ce3d0201';
const OID_P256 = '2a8648ce3d030107';
const OID_ECDSA_SHA256 = '2a8648ce3d040302';
const OID_COMMON_NAME = '550403';
const OID_EXTENSION_REQUEST = '2a864886f70d01090e';
const OID_SAN = '551d11';

const hex = (b: Uint8Array) => [...b].map((x) => x.toString(16).padStart(2, '0')).join('');
const text = (b: Uint8Array) => new TextDecoder().decode(b);

/**
 * Accepts a PEM CSR only when it asks for exactly `name`: an ECDSA P-256 key, subject empty or
 * CN=name, one subjectAltName holding that one dNSName, no other extension or attribute, and a
 * valid self-signature. Anything else throws [`CsrRefused`].
 */
export async function checkCsr(pem: string, name: string): Promise<EdgeCsr> {
  try {
    const der = pemToDer(pem, 'CERTIFICATE REQUEST');
    const [info, algorithm, signature] = sequence(der);
    if (!info || info.tag !== SEQUENCE || !algorithm || !signature || signature.tag !== 0x03) throw new CsrRefused('not a request');
    const fields = elements(info.body);
    checkSubject(at(fields, 1, SEQUENCE), name);
    const spki = at(fields, 2, SEQUENCE);
    checkKey(spki);
    checkNames(at(fields, 3, 0xa0), name);
    if (fields.length !== 4) throw new CsrRefused('unexpected fields');
    await checkSignature(info.raw, spki.raw, algorithm, signature);
    return { der, spki: toBase64(spki.raw) };
  } catch (err) {
    if (err instanceof DerError) throw new CsrRefused(`malformed: ${err.message}`);
    throw err;
  }
}

function checkSubject(subject: Node, name: string): void {
  for (const rdn of elements(subject.body)) {
    for (const attr of elements(rdn.body)) {
      const [oid, value] = elements(attr.body);
      if (!oid || !value || hex(oid.body) !== OID_COMMON_NAME || text(value.body) !== name) {
        throw new CsrRefused('subject names something else');
      }
    }
  }
}

function checkKey(spki: Node): void {
  const algorithm = elements(at(elements(spki.body), 0, SEQUENCE).body);
  const oids = algorithm.map((n) => hex(n.body));
  if (oids.length !== 2 || oids[0] !== OID_EC_PUBLIC_KEY || oids[1] !== OID_P256) throw new CsrRefused('key is not ECDSA P-256');
}

function checkNames(attributes: Node, name: string): void {
  const list = elements(attributes.body);
  if (list.length !== 1) throw new CsrRefused('expected one attribute');
  const [oid, values] = elements(at(list, 0, SEQUENCE).body);
  if (!oid || !values || hex(oid.body) !== OID_EXTENSION_REQUEST) throw new CsrRefused('unexpected attribute');
  const extensions = sequence(values.body);
  if (extensions.length !== 1) throw new CsrRefused('only subjectAltName is allowed');
  const extension = elements(at(extensions, 0, SEQUENCE).body);
  const value = extension.at(-1);
  if (hex(at(extension, 0, 0x06).body) !== OID_SAN || !value || value.tag !== 0x04) throw new CsrRefused('only subjectAltName is allowed');
  const names = sequence(value.body);
  const only = names[0];
  // GeneralName dNSName is [2] IMPLICIT IA5String.
  if (names.length !== 1 || !only || only.tag !== 0x82 || text(only.body) !== name) throw new CsrRefused(`must name only ${name}`);
}

async function checkSignature(signed: Uint8Array, spki: Uint8Array, algorithm: Node, signature: Node): Promise<void> {
  const oid = elements(algorithm.body)[0];
  if (!oid || hex(oid.body) !== OID_ECDSA_SHA256) throw new CsrRefused('signature is not ECDSA with SHA-256');
  // BIT STRING: one "unused bits" byte, then SEQUENCE { r INTEGER, s INTEGER }.
  const [r, s] = sequence(signature.body.subarray(1));
  if (!r || !s) throw new CsrRefused('bad signature');
  const raw = new Uint8Array(64);
  raw.set(fixed32(r.body), 0);
  raw.set(fixed32(s.body), 32);
  const key = await crypto.subtle.importKey('spki', spki, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify']);
  if (!(await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, raw, signed))) throw new CsrRefused('bad signature');
}

function fixed32(integer: Uint8Array): Uint8Array {
  let start = 0;
  while (start < integer.length - 1 && integer[start] === 0) start++;
  const v = integer.subarray(start);
  if (v.length > 32) throw new CsrRefused('bad signature');
  const out = new Uint8Array(32);
  out.set(v, 32 - v.length);
  return out;
}
