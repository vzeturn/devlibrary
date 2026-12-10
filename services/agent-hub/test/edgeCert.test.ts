// RT-2352 S5: the on-site name and certificate, against fake DNS and fake ACME.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fromBase64 } from '../src/domain/der';
import { checkCsr } from '../src/domain/edgeCsr';
import { getAgent } from '../src/repo/agents';
import { getEdgeCert } from '../src/repo/edgeCerts';
import type { AcmeIssuer } from '../src/services/acme';
import type { DnsProvider } from '../src/services/dnsProvider';
import { isPrivateIpv4, observeEdge, reconcileEdgeCerts, type EdgeDeps } from '../src/services/edgeCert';
import { certPem, csrPem, hostKey, type HostKey } from './edgeFixtures';
import { admin, enrollAgent, heartbeatBody, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

const NAME = 'muine.lan.azolo.vn';
const DAY = 86_400;

let env: TestEnv;
let agent: TestAgent;
let host: HostKey;
let csr: string;
let aRecords: [string, string][];
let orders: string[];
let expiry: number;
let deps: EdgeDeps;

const dns: DnsProvider = {
  async upsertA(name, ip) {
    aRecords.push([name, ip]);
  },
  async addTxt() {},
  async removeTxt() {},
};

/** Signs whatever key is in the request, expiring at `expiry`. */
const acme: AcmeIssuer = {
  async issue(name, der) {
    orders.push(name);
    const request = await checkCsr(`-----BEGIN CERTIFICATE REQUEST-----\n${btoa(String.fromCharCode(...der))}\n-----END CERTIFICATE REQUEST-----`, name);
    return certPem(fromBase64(request.spki), expiry);
  },
};

const metrics = (over: Record<string, unknown> = {}) => ({ edge_name: NAME, lan_ip: '192.168.1.10', csr, ...over });
const report = (over: Record<string, unknown> = {}) => ({ modules: [{ name: 'pda_cert', state: 'running', restarts: 0, metrics: metrics(over) }] });

async function observe(over: Record<string, unknown> = {}, now = T0, who = agent): Promise<void> {
  const row = await getAgent(env.DB, who.id);
  await observeEdge(env, row!, heartbeatBody(who, '1.5.0', report(over)) as never, now, deps);
}

const row = () => getEdgeCert(env.DB, agent.id);

async function pushed(): Promise<{ name: string; chain_pem: string }[]> {
  const res = await env.DB.prepare("SELECT args FROM commands WHERE agent_id = ?1 AND kind = 'pda.cert' ORDER BY created_at")
    .bind(agent.id)
    .all<{ args: string }>();
  return res.results.map((c) => JSON.parse(c.args) as { name: string; chain_pem: string });
}

async function setSite(who: TestAgent, site: string): Promise<void> {
  const res = await admin(env, 'PUT', `/admin/agents/${who.id}/config`, { body: { modules: { pda_cert: { site } } } });
  expect(res.status).toBe(200);
}

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  env = testEnv();
  agent = await enrollAgent(env, 'acme');
  await setSite(agent, 'muine');
  host = await hostKey();
  csr = await csrPem(host, { names: [NAME] });
  aRecords = [];
  orders = [];
  expiry = T0 + 90 * DAY;
  deps = { dns, acme };
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('A record', () => {
  it('is created on the first report and moved only when the LAN address changes', async () => {
    await observe();
    await observe({}, T0 + 60);
    expect(aRecords).toEqual([[NAME, '192.168.1.10']]);
    await observe({ lan_ip: '192.168.1.77' }, T0 + 120);
    expect(aRecords).toEqual([[NAME, '192.168.1.10'], [NAME, '192.168.1.77']]);
    expect(await row()).toMatchObject({ lan_ip: '192.168.1.77', dns_ip: '192.168.1.77' });
  });

  it('is retried by the cron pass after the DNS API failed', async () => {
    deps = { dns: { ...dns, upsertA: () => Promise.reject(new Error('boom')) }, acme: null };
    await observe();
    expect(await row()).toMatchObject({ dns_ip: null, last_error: 'dns: boom' });
    await reconcileEdgeCerts(env, T0 + 60, { dns, acme });
    expect(aRecords).toEqual([[NAME, '192.168.1.10']]);
    expect((await row())?.dns_ip).toBe('192.168.1.10');
  });

  it('never points at a public address', async () => {
    await observe({ lan_ip: '8.8.8.8' });
    expect(aRecords).toEqual([]);
    expect(await row()).toBeNull();
    expect(['10.0.0.1', '172.31.0.1', '192.168.0.1'].every(isPrivateIpv4)).toBe(true);
    expect(['172.32.0.1', '127.0.0.1', '169.254.1.1', '192.168.1.256', 'x'].some(isPrivateIpv4)).toBe(false);
  });
});

describe('CSR name check', () => {
  const refused: [string, () => Promise<string>][] = [
    ['another name', () => csrPem(host, { names: ['other.lan.azolo.vn'] })],
    ['a second name', () => csrPem(host, { names: [NAME, 'azolo.vn'] })],
    ['a wildcard', () => csrPem(host, { names: ['*.lan.azolo.vn'] })],
    ['another common name', () => csrPem(host, { names: [NAME], commonName: 'azolo.vn' })],
    ['a signature by another key', async () => csrPem({ spki: host.spki, keys: (await hostKey()).keys }, { names: [NAME] })],
    ['no request at all', async () => 'not a csr'],
  ];

  it.each(refused)('refuses %s: nothing stored, no DNS write, no order', async (_label, make) => {
    await observe({ csr: await make() });
    await reconcileEdgeCerts(env, T0, deps);
    expect(await row()).toBeNull();
    expect(aRecords).toEqual([]);
    expect(orders).toEqual([]);
  });

  it('accepts the common name when it is the site name', async () => {
    await observe({ csr: await csrPem(host, { names: [NAME], commonName: NAME }) });
    expect((await row())?.name).toBe(NAME);
  });

  it('refuses a report naming another site than the config of the agent', async () => {
    await observe({ edge_name: 'other.lan.azolo.vn', csr: await csrPem(host, { names: ['other.lan.azolo.vn'] }) });
    expect(await row()).toBeNull();
    expect(aRecords).toEqual([]);
  });

  it('refuses a name another agent holds', async () => {
    await observe();
    const second = await enrollAgent(env, 'second');
    await setSite(second, 'muine');
    await observe({ lan_ip: '192.168.1.99' }, T0, second);
    expect(await getEdgeCert(env.DB, second.id)).toBeNull();
    expect(aRecords).toEqual([[NAME, '192.168.1.10']]);
  });
});

describe('failing DNS', () => {
  it('is left to the cron pass by later heartbeats', async () => {
    let calls = 0;
    const down: DnsProvider = {
      ...dns,
      async upsertA() {
        calls++;
        throw new Error('cloudflare down');
      },
    };
    deps = { ...deps, dns: down };
    await observe();
    expect(await row()).toMatchObject({ next_attempt_at: T0 + 3600 });
    await observe({}, T0 + 60);
    await observe({}, T0 + 120);
    expect(calls).toBe(1);
    await reconcileEdgeCerts(env, T0 + 180, deps);
    expect(calls).toBe(2);
    expect(await row()).toMatchObject({ next_attempt_at: T0 + 3600 });
  });
});

describe('certificate', () => {
  it('is issued by the cron pass and pushed once on the next heartbeat', async () => {
    await observe();
    expect(await pushed()).toEqual([]);
    await reconcileEdgeCerts(env, T0, deps);
    expect(orders).toEqual([NAME]);
    expect(await row()).toMatchObject({ not_after: expiry, last_error: null });
    await observe({}, T0 + 60);
    await observe({}, T0 + 120);
    expect(await pushed()).toEqual([{ name: NAME, chain_pem: (await row())!.cert_pem }]);
    await reconcileEdgeCerts(env, T0 + 180, deps);
    expect(orders).toHaveLength(1);
  });

  it('is pushed again after an hour while the host still lacks it', async () => {
    await observe();
    await reconcileEdgeCerts(env, T0, deps);
    await observe({}, T0 + 60);
    await observe({}, T0 + 60 + 3601);
    expect(await pushed()).toHaveLength(2);
  });

  it('is swapped for a new one within 30 days of expiry, then left alone', async () => {
    await observe();
    await reconcileEdgeCerts(env, T0, deps);
    const first = (await row())!.cert_pem!;
    const firstExpiry = expiry;
    await observe({ cert_not_after: firstExpiry }, T0 + 60);
    expect(await pushed()).toEqual([]);

    await reconcileEdgeCerts(env, firstExpiry - 31 * DAY, deps);
    expect(orders).toHaveLength(1);

    const later = firstExpiry - 29 * DAY;
    expiry = later + 90 * DAY;
    await reconcileEdgeCerts(env, later, deps);
    const second = (await row())!.cert_pem!;
    expect(orders).toHaveLength(2);
    expect(second).not.toBe(first);

    await observe({ cert_not_after: firstExpiry }, later + 60);
    expect(await pushed()).toEqual([{ name: NAME, chain_pem: second }]);
    await observe({ cert_not_after: expiry }, later + 4000);
    expect(await pushed()).toHaveLength(1);
  });

  it('is ordered again at once when the host changes its key', async () => {
    await observe();
    await reconcileEdgeCerts(env, T0, deps);
    csr = await csrPem(await hostKey(), { names: [NAME] });
    await observe({}, T0 + 60);
    expect(await pushed()).toEqual([]);
    await reconcileEdgeCerts(env, T0 + 120, deps);
    expect(orders).toHaveLength(2);
  });

  it('is not stored when it is for another key, and is retried an hour later', async () => {
    const other = await hostKey();
    await observe();
    await reconcileEdgeCerts(env, T0, { dns, acme: { issue: async () => certPem(other.spki, expiry) } });
    expect(await row()).toMatchObject({ cert_pem: null, last_error: 'acme: issued certificate is for another key', next_attempt_at: T0 + 3600 });
    await reconcileEdgeCerts(env, T0 + 60, deps);
    expect(orders).toEqual([]);
    await reconcileEdgeCerts(env, T0 + 3601, deps);
    expect(orders).toEqual([NAME]);
  });

  it('records why nothing happens without credentials', async () => {
    deps = { dns: null, acme: null };
    await observe();
    expect((await row())?.last_error).toBe('dns_not_configured');
    await reconcileEdgeCerts(env, T0, deps);
    expect((await row())?.last_error).toBe('acme_not_configured');
  });

  it('is fed by the signed heartbeat route', async () => {
    const res = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.5.0', report()));
    expect(res.status).toBe(200);
    expect(await row()).toMatchObject({ name: NAME, lan_ip: '192.168.1.10', last_error: 'dns_not_configured' });
  });
});
