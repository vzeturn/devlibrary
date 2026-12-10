// Test-only DER builders: a PKCS#10 request and a certificate, with throwaway keys made at run time.
import { toBase64 } from '../src/domain/der';

type Bytes = Uint8Array;

function tlv(tag: number, ...parts: Bytes[]): Bytes {
  const body = parts.flatMap((p) => [...p]);
  const n = body.length;
  const len = n < 128 ? [n] : n < 256 ? [0x81, n] : [0x82, n >> 8, n & 0xff];
  return new Uint8Array([tag, ...len, ...body]);
}
const seq = (...p: Bytes[]) => tlv(0x30, ...p);
const set = (...p: Bytes[]) => tlv(0x31, ...p);
const oid = (...b: number[]) => tlv(0x06, new Uint8Array(b));
const int = (b: Bytes) => tlv(0x02, (b[0]! & 0x80) !== 0 ? new Uint8Array([0, ...b]) : b);
const text = (tag: number, s: string) => tlv(tag, new TextEncoder().encode(s));
const bits = (b: Bytes) => tlv(0x03, new Uint8Array([0]), b);

const ECDSA_SHA256 = seq(oid(0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02));
const commonName = (cn: string) => set(seq(oid(0x55, 0x04, 0x03), text(0x0c, cn)));

export function pem(label: string, der: Bytes): string {
  return `-----BEGIN ${label}-----\n${toBase64(der).replace(/(.{64})/g, '$1\n')}\n-----END ${label}-----\n`;
}

export interface HostKey {
  keys: CryptoKeyPair;
  spki: Bytes;
}

export async function hostKey(): Promise<HostKey> {
  const keys = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify'])) as CryptoKeyPair;
  return { keys, spki: new Uint8Array((await crypto.subtle.exportKey('spki', keys.publicKey)) as ArrayBuffer) };
}

export interface CsrOptions {
  /** The subjectAltName dNSNames. */
  names: string[];
  commonName?: string;
}

export async function csrPem(host: HostKey, o: CsrOptions): Promise<string> {
  const san = seq(oid(0x55, 0x1d, 0x11), tlv(0x04, seq(...o.names.map((n) => text(0x82, n)))));
  const request = seq(oid(0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e), set(seq(san)));
  const info = seq(int(new Uint8Array([0])), o.commonName ? seq(commonName(o.commonName)) : seq(), host.spki, tlv(0xa0, request));
  const raw = new Uint8Array(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, host.keys.privateKey, info));
  const signature = seq(int(raw.subarray(0, 32)), int(raw.subarray(32)));
  return pem('CERTIFICATE REQUEST', seq(info, ECDSA_SHA256, bits(signature)));
}

/** A certificate for `spki` expiring at `notAfter` (unix seconds). Its signature is not real: the hub does not check it. */
export function certPem(spki: Bytes, notAfter: number): string {
  const utc = (s: number) => text(0x17, new Date(s * 1000).toISOString().replace(/[-:T]/g, '').slice(2, 14) + 'Z');
  const tbs = seq(
    tlv(0xa0, int(new Uint8Array([2]))),
    int(new Uint8Array([1])),
    ECDSA_SHA256,
    seq(commonName('Test CA')),
    seq(utc(notAfter - 90 * 86_400), utc(notAfter)),
    seq(),
    spki,
  );
  return pem('CERTIFICATE', seq(tbs, ECDSA_SHA256, bits(new Uint8Array([0]))));
}
