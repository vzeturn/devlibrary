import { beforeEach, describe, expect, it, vi } from 'vitest';
import { admin, enrollAgent, manifestText, setNow, signed, T0, testEnv, type TestEnv } from './helpers';

let env: TestEnv;

// RT-3075: a canary agent whose launcher polls .../stable still gets the canary manifest.
describe('stable request from a canary agent', () => {
  beforeEach(async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    setNow(T0);
    env = testEnv();
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent/2.0.3', manifestText('2.0.3', 'canary', T0 - 100))).status).toBe(200);
  });

  it('serves canary to a canary agent', async () => {
    const agent = await enrollAgent(env, 'c1', { version: '2.0.2' });
    await admin(env, 'PUT', `/admin/agents/${agent.id}/channel`, { channel: 'canary' });
    const res = await signed(env, agent, 'GET', '/v1/releases/dl-agent/stable', undefined, { userAgent: 'dl-agent/2.0.0' });
    expect(res.status).toBe(200);
    expect(await res.text()).toBe(manifestText('2.0.3', 'canary', T0 - 100));
  });

  it.each([['dl-agent/1.5.0'], [undefined]])('keeps a canary agent with user-agent %s on stable (local opt-out)', async (userAgent) => {
    const agent = await enrollAgent(env, 'c3', { version: '1.5.0' });
    await admin(env, 'PUT', `/admin/agents/${agent.id}/channel`, { channel: 'canary' });
    expect((await signed(env, agent, 'GET', '/v1/releases/dl-agent/stable', undefined, { userAgent })).status).toBe(404);
  });

  it('keeps a stable agent on stable', async () => {
    const agent = await enrollAgent(env, 's1', { version: '2.0.2' });
    expect((await signed(env, agent, 'GET', '/v1/releases/dl-agent/stable', undefined, { userAgent: 'dl-agent/2.0.0' })).status).toBe(404);
  });

  it('still holds a canary agent', async () => {
    const agent = await enrollAgent(env, 'c2', { version: '2.0.2' });
    await admin(env, 'PUT', `/admin/agents/${agent.id}/channel`, { channel: 'canary' });
    expect((await admin(env, 'POST', '/admin/tenants/c2/hold', {})).status).toBe(201);
    expect((await signed(env, agent, 'GET', '/v1/releases/dl-agent/stable')).status).toBe(404);
  });
});
