// DNS writes for the on-site names, behind an interface. The real one is the Cloudflare API of
// zone azolo.vn: secret CF_DNS_TOKEN (permission Zone > DNS > Edit, that zone only) and var CF_DNS_ZONE_ID.

export interface DnsProvider {
  /** Makes `name` have exactly one A record, pointing at `ip`, not proxied. */
  upsertA(name: string, ip: string): Promise<void>;
  addTxt(name: string, value: string): Promise<void>;
  removeTxt(name: string, value: string): Promise<void>;
}

interface Record_ {
  id: string;
  content: string;
}

const API = 'https://api.cloudflare.com/client/v4';

export function cloudflareDns(token: string, zoneId: string, send: typeof fetch = fetch): DnsProvider {
  async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
    const res = await send(`${API}/zones/${zoneId}/dns_records${path}`, {
      method,
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
    const json = (await res.json().catch(() => null)) as { success?: boolean; result?: T; errors?: { code: number }[] } | null;
    if (!res.ok || !json?.success) {
      throw new Error(`cloudflare dns ${method} failed: http ${res.status} codes ${json?.errors?.map((e) => e.code).join(',') ?? 'none'}`);
    }
    return json.result as T;
  }

  const find = (type: string, name: string) =>
    call<Record_[]>('GET', `?type=${type}&name=${encodeURIComponent(name)}`);

  return {
    async upsertA(name, ip) {
      const [first, ...extra] = await find('A', name);
      const record = { type: 'A', name, content: ip, ttl: 60, proxied: false };
      if (first) await call('PUT', `/${first.id}`, record);
      else await call('POST', '', record);
      for (const r of extra) await call('DELETE', `/${r.id}`);
    },
    async addTxt(name, value) {
      await call('POST', '', { type: 'TXT', name, content: value, ttl: 60 });
    },
    async removeTxt(name, value) {
      for (const r of await find('TXT', name)) {
        if (r.content.replace(/^"|"$/g, '') === value) await call('DELETE', `/${r.id}`);
      }
    },
  };
}
