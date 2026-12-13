import { beforeEach, describe, expect, it } from 'vitest';
import { admin, enrollAgent, heartbeatBody, manifestText, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

/** dl-agent 2.0 release kinds (RT-3075): payload (the 1.x line), content and launcher. */
const withKind = (kind: string, version: string, channel: 'canary' | 'stable'): string =>
  manifestText(version, channel, T0).replace('"product":"dl-agent",', `"product":"dl-agent","kind":"${kind}",`);

let env: TestEnv;
let agent: TestAgent;
const fetchManifest = async (q: string): Promise<Response> => signed(env, agent, 'GET', `/v1/releases/dl-agent/canary${q}`);

beforeEach(async () => {
  env = testEnv();
  agent = await enrollAgent(env, 'a1', { demo: true });
});

describe('release kinds', () => {
  it('serves the 1.x payload line unchanged when no kind is asked for', async () => {
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent/1.5.0', manifestText('1.5.0', 'canary', T0))).status).toBe(200);
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent-launcher/2.0.0', withKind('launcher', '2.0.0', 'canary'))).status).toBe(200);
    const res = await fetchManifest('');
    expect(res.status).toBe(200);
    expect(((await res.json()) as { version: string }).version).toBe('1.5.0');
  });

  it('serves launcher and content manifests from their own lines', async () => {
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent-launcher/2.0.0', withKind('launcher', '2.0.0', 'canary'))).status).toBe(200);
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent-content/2.0.1', withKind('content', '2.0.1', 'canary'))).status).toBe(200);
    const l = (await (await fetchManifest('?kind=launcher')).json()) as { version: string; kind: string };
    expect([l.version, l.kind]).toEqual(['2.0.0', 'launcher']);
    const c = (await (await fetchManifest('?kind=content')).json()) as { version: string };
    expect(c.version).toBe('2.0.1');
    expect((await fetchManifest('')).status).toBe(404);
  });

  it('refuses an unknown kind, and a kind published under the wrong line', async () => {
    expect((await fetchManifest('?kind=bogus')).status).toBe(400);
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent/2.0.0', withKind('launcher', '2.0.0', 'canary'))).status).toBe(400);
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent-content/2.0.0', withKind('launcher', '2.0.0', 'canary'))).status).toBe(400);
  });

  it('records the launcher version a heartbeat reports as its own line', async () => {
    const res = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '2.0.0', { launcher_version: '2.0.0', payload_version: '2.0.0' }));
    expect(res.status).toBe(200);
    const row = await env.DB.prepare("SELECT version FROM agent_versions WHERE agent_id = ?1 AND product = 'dl-agent-launcher'").bind(agent.id).first<{ version: string }>();
    expect(row?.version).toBe('2.0.0');
  });
});
