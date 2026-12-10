// A small ACME (RFC 8555) client: one dns-01 order for one name from a ready-made CSR.
import { toBase64 } from '../domain/der';
import { logError } from '../lib/http';
import type { DnsProvider } from './dnsProvider';

/** Used unless ACME_DIRECTORY says otherwise, so nothing reaches production by accident. */
export const LETSENCRYPT_STAGING = 'https://acme-staging-v02.api.letsencrypt.org/directory';

export interface AcmeIssuer {
  /** The PEM chain for `name`, signed over the key in `csr` (DER). */
  issue(name: string, csr: Uint8Array): Promise<string>;
}

export interface AcmeOptions {
  directory: string;
  /** The account key: an ECDSA P-256 private JWK. */
  accountKey: JsonWebKey;
  dns: DnsProvider;
  fetch?: typeof fetch;
  sleep?: (ms: number) => Promise<void>;
  /** Wait between publishing the TXT record and asking for validation. */
  propagationMs?: number;
}

interface Directory {
  newNonce: string;
  newAccount: string;
  newOrder: string;
}
interface Order {
  status: string;
  authorizations: string[];
  finalize: string;
  certificate?: string;
}
interface Authorization {
  status: string;
  challenges: { type: string; url: string; token: string }[];
}

const POLLS = 20;
const POLL_MS = 3000;

const b64url = (b: Uint8Array) => toBase64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const utf8 = (s: string) => new TextEncoder().encode(s);
const sha256 = async (s: string) => b64url(new Uint8Array(await crypto.subtle.digest('SHA-256', utf8(s))));

export function acmeIssuer(o: AcmeOptions): AcmeIssuer {
  const send = o.fetch ?? fetch;
  const sleep = o.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const { x, y } = o.accountKey;
  // Key order matters: this exact JSON is what the thumbprint hashes (RFC 7638).
  const jwk = { crv: 'P-256', kty: 'EC', x, y };

  async function issue(name: string, csr: Uint8Array): Promise<string> {
    const key = await crypto.subtle.importKey('jwk', o.accountKey, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
    const dirRes = await send(o.directory);
    if (!dirRes.ok) throw new Error(`acme directory: http ${dirRes.status}`);
    const dir = (await dirRes.json()) as Directory;
    let nonce: string | null = null;
    let kid: string | null = null;

    /** A signed request; `payload === null` is POST-as-GET. Retries one stale nonce. */
    async function post(url: string, payload: unknown, retried = false): Promise<Response> {
      nonce ??= (await send(dir.newNonce, { method: 'HEAD' })).headers.get('replay-nonce');
      if (!nonce) throw new Error('acme: no nonce');
      const header = { alg: 'ES256', nonce, url, ...(kid ? { kid } : { jwk }) };
      const protected_ = b64url(utf8(JSON.stringify(header)));
      const body = payload === null ? '' : b64url(utf8(JSON.stringify(payload)));
      const signature = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, utf8(`${protected_}.${body}`));
      const res = await send(url, {
        method: 'POST',
        headers: { 'content-type': 'application/jose+json' },
        body: JSON.stringify({ protected: protected_, payload: body, signature: b64url(new Uint8Array(signature)) }),
      });
      nonce = res.headers.get('replay-nonce');
      if (res.ok) return res;
      const problem = (await res.json().catch(() => null)) as { type?: string; detail?: string } | null;
      if (!retried && problem?.type?.endsWith(':badNonce')) return post(url, payload, true);
      throw new Error(`acme: http ${res.status} ${problem?.type ?? ''} ${problem?.detail ?? ''}`.trim());
    }

    async function poll<T extends { status: string }>(url: string, done: string): Promise<T> {
      for (let i = 0; i < POLLS; i++) {
        const v = (await (await post(url, null)).json()) as T;
        if (v.status === done) return v;
        if (v.status === 'invalid') throw new Error(`acme: ${url} is invalid`);
        await sleep(POLL_MS);
      }
      throw new Error(`acme: timed out waiting for ${done}`);
    }

    kid = (await post(dir.newAccount, { termsOfServiceAgreed: true })).headers.get('location');
    if (!kid) throw new Error('acme: no account url');
    const created = await post(dir.newOrder, { identifiers: [{ type: 'dns', value: name }] });
    const orderUrl = created.headers.get('location');
    if (!orderUrl) throw new Error('acme: no order url');
    const order = (await created.json()) as Order;
    const thumbprint = await sha256(JSON.stringify(jwk));

    for (const url of order.authorizations) {
      const authz = (await (await post(url, null)).json()) as Authorization;
      if (authz.status === 'valid') continue;
      const challenge = authz.challenges.find((c) => c.type === 'dns-01');
      if (!challenge) throw new Error('acme: no dns-01 challenge');
      const record = `_acme-challenge.${name}`;
      const value = await sha256(`${challenge.token}.${thumbprint}`);
      await o.dns.addTxt(record, value);
      try {
        await sleep(o.propagationMs ?? 15_000);
        await post(challenge.url, {});
        await poll<Authorization>(url, 'valid');
      } finally {
        // A leftover TXT record is harmless; throwing here would replace the ACME error.
        await o.dns.removeTxt(record, value).catch((err: unknown) => logError('edge_txt_cleanup_failed', err, { name: record }));
      }
    }

    await post(order.finalize, { csr: b64url(csr) });
    const finished = await poll<Order>(orderUrl, 'valid');
    if (!finished.certificate) throw new Error('acme: no certificate url');
    return (await post(finished.certificate, null)).text();
  }

  return { issue };
}
