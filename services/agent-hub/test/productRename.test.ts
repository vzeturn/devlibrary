import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { admin, enrollRequest, heartbeatBody, newKeys, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

// Slug-safe product tenants (migration 0015): checkin mints arrival codes with its tenant slug as
// external_id; renaming the slug (demo-x-2a1e73 -> x) must leave enrolled agents on the same tenant.
let env: TestEnv;
let key: string;
const OLD = 'demo-an-lam-ninh-van-bay-2a1e73';
const NEW = 'an-lam-ninh-van-bay';
const TENANT = `arrival-${OLD}`;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv();
  key = await newKey('arrival');
});
afterEach(() => vi.useRealTimers());

async function newKey(product: string): Promise<string> {
  const res = await admin(env, 'POST', '/admin/product-keys', { product, label: `${product} platform` });
  return ((await res.json()) as { key: string }).key;
}

function post(path: string, bearer: string, body: unknown): Promise<Response> {
  const headers = { 'Content-Type': 'application/json', Authorization: `Bearer ${bearer}` };
  return Promise.resolve(app.request(`https://hub.test${path}`, { method: 'POST', headers, body: JSON.stringify(body) }, env));
}

async function mint(externalId: string): Promise<{ code: string; tenant_id: string }> {
  const res = await post('/products/arrival/enroll-codes', key, { external_id: externalId, name: 'An Lam Ninh Van Bay' });
  expect(res.status).toBe(201);
  return (await res.json()) as { code: string; tenant_id: string };
}

const rename = (from: string, to: string, bearer = key) => post('/products/arrival/renames', bearer, { from, to });

async function enroll(code: string): Promise<TestAgent> {
  const { keys, publicKey } = await newKeys();
  const res = await enrollRequest(env, { code, public_key: publicKey, hostname: 'FO', os: 'windows', arch: 'x86_64', version: '1.0.0', modules: ['arrival'] });
  expect(res.status).toBe(200);
  return { id: ((await res.json()) as { agent_id: string }).agent_id, keys, publicKey };
}

async function agentOf(id: string): Promise<{ tenant_id: string; products: { product: string; external_id: string }[] }> {
  return ((await (await admin(env, 'GET', `/admin/agents/${id}`)).json()) as { agent: never }).agent;
}

const links = () => env.DB.raw.prepare('SELECT product, external_id, tenant_id, agent_id FROM product_links ORDER BY external_id').all();

describe('product tenant rename (slug change)', () => {
  it('keeps the enrolled agent on the same tenant: heartbeat and module re-attach still authorize', async () => {
    const minted = await mint(OLD);
    expect(minted.tenant_id).toBe(TENANT);
    const agent = await enroll(minted.code);
    expect((await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent))).status).toBe(200);

    const res = await rename(OLD, NEW);
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ product: 'arrival', from: OLD, to: NEW, tenant_id: TENANT, links_moved: 1 });

    // The agent's identity (id + key + tenant) did not change: heartbeat still authorizes.
    expect((await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent))).status).toBe(200);
    const view = await agentOf(agent.id);
    expect(view.tenant_id).toBe(TENANT);
    expect(view.products.map((p) => [p.product, p.external_id])).toEqual([['arrival', NEW]]);

    // Module sync: a code minted under the new slug routes to the same tenant and re-attaches.
    const again = await mint(NEW);
    expect(again.tenant_id).toBe(TENANT);
    expect((await signed(env, agent, 'POST', '/v1/attach', { code: again.code })).status).toBe(200);
    // The old slug still resolves to the same tenant (alias), no second tenant appears.
    expect((await mint(OLD)).tenant_id).toBe(TENANT);
    expect(env.DB.raw.prepare("SELECT id FROM tenants WHERE id LIKE 'arrival-%'").all()).toEqual([{ id: TENANT }]);
    expect(links()).toEqual([{ product: 'arrival', external_id: NEW, tenant_id: TENANT, agent_id: agent.id }]);
    expect((await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent))).status).toBe(200);
  });

  it('moves a code minted before the rename to the new slug', async () => {
    const before = await mint(OLD);
    expect((await rename(OLD, NEW)).status).toBe(200);
    const agent = await enroll(before.code);
    expect(await agentOf(agent.id)).toMatchObject({ tenant_id: TENANT, products: [{ product: 'arrival', external_id: NEW }] });
  });

  it('is idempotent and can rename again (old ids keep resolving)', async () => {
    const agent = await enroll((await mint(OLD)).code);
    expect((await rename(OLD, NEW)).status).toBe(200);
    expect(await (await rename(OLD, NEW)).json()).toMatchObject({ tenant_id: TENANT, links_moved: 0 });
    expect(await (await rename(NEW, 'an-lam')).json()).toMatchObject({ tenant_id: TENANT, links_moved: 1 });
    for (const id of [OLD, NEW, 'an-lam']) expect((await mint(id)).tenant_id).toBe(TENANT);
    expect(links()).toEqual([{ product: 'arrival', external_id: 'an-lam', tenant_id: TENANT, agent_id: agent.id }]);
  });

  it('refuses a taken, unknown or unchanged id and another product key; admin may rename', async () => {
    await mint(OLD);
    await mint('other-hotel');
    expect((await rename(OLD, 'other-hotel')).status).toBe(409);
    expect((await rename('nobody', NEW)).status).toBe(404);
    expect((await rename(OLD, OLD)).status).toBe(400);
    expect((await rename(OLD, 'bad id')).status).toBe(400);
    expect((await rename(OLD, NEW, await newKey('pda'))).status).toBe(401);
    const res = await admin(env, 'POST', '/admin/product-renames', { product: 'arrival', from: OLD, to: NEW });
    expect(await res.json()).toMatchObject({ tenant_id: TENANT, links_moved: 0 });
    expect((await mint(NEW)).tenant_id).toBe(TENANT);
  });
});
