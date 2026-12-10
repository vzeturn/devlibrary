// RT-2352 S5: the real DNS and ACME clients against a fake HTTP side.
import { describe, expect, it } from 'vitest';
import { acmeIssuer } from '../src/services/acme';
import { cloudflareDns, type DnsProvider } from '../src/services/dnsProvider';

const json = (body: unknown, init: ResponseInit = {}) => new Response(JSON.stringify(body), init);

function cloudflare(existing: { id: string; content: string }[]) {
  const calls: { method: string; path: string; body?: unknown }[] = [];
  const send = (async (url: string, init: RequestInit) => {
    const path = url.split('/dns_records')[1]!;
    calls.push({ method: init.method!, path, ...(init.body ? { body: JSON.parse(init.body as string) } : {}) });
    return json({ success: true, result: init.method === 'GET' ? existing : {} });
  }) as typeof fetch;
  return { calls, dns: cloudflareDns('token', 'zone', send) };
}

const record = { type: 'A', name: 'a.lan.azolo.vn', content: '10.0.0.2', ttl: 60, proxied: false };

describe('cloudflare DNS', () => {
  it('creates the A record, unproxied, when there is none', async () => {
    const { calls, dns } = cloudflare([]);
    await dns.upsertA(record.name, record.content);
    expect(calls.slice(1)).toEqual([{ method: 'POST', path: '', body: record }]);
  });

  it('updates the existing A record and deletes the extras', async () => {
    const { calls, dns } = cloudflare([{ id: 'one', content: '10.0.0.1' }, { id: 'two', content: '10.0.0.9' }]);
    await dns.upsertA(record.name, record.content);
    expect(calls.slice(1)).toEqual([{ method: 'PUT', path: '/one', body: record }, { method: 'DELETE', path: '/two' }]);
  });

  it('removes only the TXT record with that value, quoted or not', async () => {
    const { calls, dns } = cloudflare([{ id: 'one', content: '"mine"' }, { id: 'two', content: 'theirs' }]);
    await dns.removeTxt('_acme-challenge.a.lan.azolo.vn', 'mine');
    expect(calls.slice(1)).toEqual([{ method: 'DELETE', path: '/one' }]);
  });

  it('throws with status and error codes, without the token', async () => {
    const dns = cloudflareDns('s3cret', 'zone', (async () => json({ success: false, errors: [{ code: 9109 }] }, { status: 403 })) as typeof fetch);
    await expect(dns.upsertA(record.name, record.content)).rejects.toThrow(/^cloudflare dns GET failed: http 403 codes 9109$/);
  });
});

describe('ACME client', () => {
  async function run(authzStatus: 'valid' | 'invalid', removeFails = false) {
    const pair = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify'])) as CryptoKeyPair;
    const accountKey = (await crypto.subtle.exportKey('jwk', pair.privateKey)) as JsonWebKey;
    const txt: string[] = [];
    const dns: DnsProvider = {
      async upsertA() {},
      async addTxt(name) {
        txt.push(`add ${name}`);
      },
      async removeTxt(name) {
        txt.push(`remove ${name}`);
        if (removeFails) throw new Error('cloudflare down');
      },
    };
    let answered = false;
    let badNonce = true;
    const reply = (body: unknown, headers: Record<string, string> = {}) => json(body, { headers: { 'replay-nonce': 'n', ...headers } });
    const send = (async (url: string) => {
      if (url === 'https://ca/dir') return json({ newNonce: 'https://ca/nonce', newAccount: 'https://ca/account', newOrder: 'https://ca/new-order' });
      if (url === 'https://ca/nonce') return reply({});
      if (url === 'https://ca/account') {
        if (badNonce) {
          badNonce = false;
          return json({ type: 'urn:ietf:params:acme:error:badNonce' }, { status: 400, headers: { 'replay-nonce': 'n2' } });
        }
        return reply({}, { location: 'https://ca/account/1' });
      }
      if (url === 'https://ca/new-order') {
        return reply({ status: 'pending', authorizations: ['https://ca/authz'], finalize: 'https://ca/finalize' }, { location: 'https://ca/order' });
      }
      if (url === 'https://ca/authz') {
        return reply({ status: answered ? authzStatus : 'pending', challenges: [{ type: 'dns-01', url: 'https://ca/challenge', token: 't' }] });
      }
      if (url === 'https://ca/challenge') {
        answered = true;
        return reply({});
      }
      if (url === 'https://ca/finalize') return reply({});
      if (url === 'https://ca/order') return reply({ status: 'valid', certificate: 'https://ca/cert' });
      if (url === 'https://ca/cert') return new Response('CHAIN', { headers: { 'replay-nonce': 'n' } });
      throw new Error(`unexpected ${url}`);
    }) as typeof fetch;
    const issuer = acmeIssuer({ directory: 'https://ca/dir', accountKey, dns, fetch: send, sleep: async () => {} });
    return { txt, issued: issuer.issue('a.lan.azolo.vn', new Uint8Array([1])) };
  }

  it('answers the dns-01 challenge, removes the TXT record and returns the chain', async () => {
    const { txt, issued } = await run('valid');
    await expect(issued).resolves.toBe('CHAIN');
    expect(txt).toEqual(['add _acme-challenge.a.lan.azolo.vn', 'remove _acme-challenge.a.lan.azolo.vn']);
  });

  it('removes the TXT record when validation fails', async () => {
    const { txt, issued } = await run('invalid');
    await expect(issued).rejects.toThrow('is invalid');
    expect(txt).toHaveLength(2);
  });

  it('reports the ACME error, not the failed TXT removal', async () => {
    const { txt, issued } = await run('invalid', true);
    await expect(issued).rejects.toThrow('is invalid');
    expect(txt).toHaveLength(2);
  });
});
