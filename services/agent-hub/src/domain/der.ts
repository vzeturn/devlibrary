// The few DER reads the hub needs: a certificate's key and expiry (parsed in Rust, RT-3590 slice 7).
import { call } from '../wasm/hubCore';

export class DerError extends Error {}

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
  const [status, a, b] = call('cert', chainPem).split('\n');
  if (status !== 'ok') throw new DerError(a);
  return { spki: a as string, notAfter: Number(b) };
}
