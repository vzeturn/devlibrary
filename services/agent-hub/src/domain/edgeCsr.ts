// The gate in front of ACME: a request is signed only for the one name the hub expects.
import { call } from '../wasm/hubCore';
import { fromBase64 } from './der';

export const EDGE_DOMAIN = 'lan.azolo.vn';

export interface EdgeCsr {
  der: Uint8Array;
  /** base64 SubjectPublicKeyInfo */
  spki: string;
}

export class CsrRefused extends Error {}

/**
 * Accepts a PEM CSR only when it asks for exactly `name`: an ECDSA P-256 key, subject empty or
 * CN=name, one subjectAltName holding that one dNSName, no other extension or attribute, and a
 * valid self-signature. Anything else throws [`CsrRefused`]. The structure is read in Rust
 * (RT-3590 slice 7); the signature is verified here with WebCrypto.
 */
export async function checkCsr(pem: string, name: string): Promise<EdgeCsr> {
  const [status, der, signed, spki, signature] = call('csr', pem, name).split('\n');
  if (status !== 'ok') throw new CsrRefused(der);
  const key = await crypto.subtle.importKey('spki', fromBase64(spki as string), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify']);
  if (!(await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, fromBase64(signature as string), fromBase64(signed as string)))) {
    throw new CsrRefused('bad signature');
  }
  return { der: fromBase64(der as string), spki: spki as string };
}
