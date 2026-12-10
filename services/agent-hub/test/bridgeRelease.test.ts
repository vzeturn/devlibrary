import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { admin, enrollAgent, manifestText, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

const H = 3600;
let env: TestEnv;

async function publish(version: string, at: number, product = 'dl-agent'): Promise<void> {
  const res = await admin(env, 'PUT', `/admin/releases/${product}/${version}`, manifestText(version, 'canary', at, product));
  expect(res.status).toBe(200);
}
const fetchManifest = (agent: TestAgent, product = 'dl-agent', channel = 'canary'): Promise<Response> =>
  signed(env, agent, 'GET', `/v1/releases/${product}/${channel}`);

describe('bridge release for agents that only trust the old signing key (RT-2129)', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['Date'] });
    setNow(T0);
    env = testEnv();
  });
  afterEach(() => vi.useRealTimers());

  describe('with the bridge and a newer release stored', () => {
    beforeEach(async () => {
      await publish('1.4.44', T0 - 2 * H);
      await publish('1.4.46', T0 - H);
    });

    it.each(['1.0.0', '1.4.9', '1.4.43'])('serves agent %s the 1.4.44 manifest byte for byte', async (version) => {
      const res = await fetchManifest(await enrollAgent(env, 'old', { version }));
      expect(res.status).toBe(200);
      expect(await res.text()).toBe(manifestText('1.4.44', 'canary', T0 - 2 * H));
    });

    it.each(['1.4.44', '1.4.46', '1.4.100'])('serves agent %s the latest manifest', async (version) => {
      const res = await fetchManifest(await enrollAgent(env, 'new', { version }));
      expect(await res.text()).toBe(manifestText('1.4.46', 'canary', T0 - H));
    });

    it('does not offer a paused bridge, nor the newer release', async () => {
      expect((await admin(env, 'POST', '/admin/releases/dl-agent/1.4.44/pause')).status).toBe(201);
      const res = await fetchManifest(await enrollAgent(env, 'old', { version: '1.4.43' }));
      expect(res.status).toBe(404);
      expect(await res.json()).toMatchObject({ error: 'no_release' });
    });

    it('keeps the tenant hold on old agents', async () => {
      const agent = await enrollAgent(env, 'old', { version: '1.4.43' });
      expect((await admin(env, 'POST', '/admin/tenants/old/hold', {})).status).toBe(201);
      expect((await fetchManifest(agent)).status).toBe(404);
    });

    it('answers 404 on a channel without a stored bridge', async () => {
      const res = await fetchManifest(await enrollAgent(env, 'old', { version: '1.4.43' }), 'dl-agent', 'stable');
      expect(res.status).toBe(404);
    });
  });

  it('answers 404 no_release when no bridge is stored, never a manifest the agent cannot verify', async () => {
    await publish('1.4.46', T0 - H);
    const res = await fetchManifest(await enrollAgent(env, 'old', { version: '1.4.43' }));
    expect(res.status).toBe(404);
    expect(await res.json()).toMatchObject({ error: 'no_release' });
  });

  it('leaves other products unchanged', async () => {
    await publish('2.0.0', T0 - H, 'other-product');
    const res = await fetchManifest(await enrollAgent(env, 'old', { version: '1.4.43' }), 'other-product');
    expect(await res.text()).toBe(manifestText('2.0.0', 'canary', T0 - H, 'other-product'));
  });
});
