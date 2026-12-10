import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { admin, enrollAgent, heartbeatBody, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

// One agent, several clouds (RT-2016, docs/decisions/0012-multi-cloud-bindings.md).
let env: TestEnv;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv();
});
afterEach(() => vi.useRealTimers());

const PMS = {
  module: 'pms-site',
  secret: { DL_AGENT_PMS_CODE: 'PMS-ONE-TIME-7731' },
  options: { '--cloud-url': 'https://azolo-demo-pms.example' },
  external_id: 'azolo-demo',
};
const PUR = {
  module: 'pms-site',
  secret: { DL_AGENT_PMS_CODE: 'PUR-ONE-TIME-5520' },
  options: { '--cloud-url': 'https://azolo-demo-pur.example' },
  external_id: 'azolo-demo',
  binding: 'pur',
};

interface Wire {
  id: string;
  kind: string;
  module?: string;
  args: Record<string, unknown>;
}

async function heartbeat(agent: TestAgent, configVersion = 0): Promise<{ commands: Wire[] }> {
  const res = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.3.16', { config_version: configVersion }));
  expect(res.status).toBe(200);
  return (await res.json()) as { commands: Wire[] };
}

async function products(agentId: string): Promise<string[]> {
  const view = (await (await admin(env, 'GET', `/admin/agents/${agentId}`)).json()) as { agent: { products: { product: string; external_id: string }[] } };
  return view.agent.products.map((p) => `${p.product}/${p.external_id}`).sort();
}

async function done(agent: TestAgent, id: string): Promise<void> {
  const res = await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: true, output: 'ok', finished_at: T0 });
  expect(res.status).toBe(200);
}

describe('bindings: several clouds on one agent', () => {
  it('attaches a second cloud next to the first: own argv, own link, no module restart', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    await admin(env, 'PUT', `/admin/agents/${agent.id}/config`, {
      body: { modules: { 'pms-site': { enabled: true, config_path: 'C:\\pms\\config.json', state_dir: 'C:\\pms\\state' } } },
    });
    const first = (await (await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, PMS)).json()) as { command: { id: string } };
    await heartbeat(agent);
    await done(agent, first.command.id);
    expect((await heartbeat(agent)).commands).toEqual([expect.objectContaining({ kind: 'restart_module', module: 'pms-site' })]);

    const res = await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, { ...PUR, ops: ['fo.hotelDate.get', 'pos.check.get'], reenroll: true });
    expect(res.status).toBe(202);
    const second = (await res.json()) as { command: { id: string } };
    const hb = await heartbeat(agent);
    // The module's own paths are not passed: the tool derives the binding's from --binding.
    expect(hb.commands).toEqual([
      expect.objectContaining({
        id: second.command.id,
        kind: 'attach',
        args: {
          module: 'pms-site',
          tool: 'pms-enroll',
          argv: ['--cloud-url', 'https://azolo-demo-pur.example', '--force', '--binding', 'pur', '--ops', 'fo.hotelDate.get,pos.check.get'],
          env: { DL_AGENT_PMS_CODE: 'PUR-ONE-TIME-5520' },
        },
      }),
    ]);
    await done(agent, second.command.id);
    // The running module picks the binding up by itself: a restart would cut the first cloud's stream.
    expect((await heartbeat(agent)).commands).toEqual([]);
    // Re-enrolling PUR did not detach PMS: two links, same external id, different products.
    expect(await products(agent.id)).toEqual(['pms-site/azolo-demo', 'pms-site:pur/azolo-demo']);
    // The first cloud's config is untouched.
    const row = env.DB.raw.prepare('SELECT body FROM configs WHERE agent_id = ?').get(agent.id) as { body: string };
    expect(JSON.parse(row.body).modules['pms-site']).toEqual({ enabled: true, config_path: 'C:\\pms\\config.json', state_dir: 'C:\\pms\\state' });
  });

  it('passes the cloud profile to pms-enroll as --profile, after --binding, and rejects an unknown one (RT-2055)', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    const res = await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, { ...PUR, profile: 'azolo-pur' });
    expect(res.status).toBe(202);
    const hb = await heartbeat(agent);
    expect((hb.commands[0]?.args as { argv: string[] }).argv).toEqual(['--cloud-url', 'https://azolo-demo-pur.example', '--binding', 'pur', '--profile', 'azolo-pur']);
    const bad = await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, { ...PUR, profile: 'nope' });
    expect(bad.status).toBe(400);
    const noBinding = await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, { ...PMS, profile: 'smile-pms' });
    expect(noBinding.status).toBe(202);
    const hb2 = await heartbeat(agent);
    expect((hb2.commands.at(-1)?.args as { argv: string[] }).argv).toEqual(['--cloud-url', 'https://azolo-demo-pms.example', '--profile', 'smile-pms']);
  });

  it('keeps the old single attach exactly as before (no binding, re-enrol replaces the default link)', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, PMS);
    // A later second, so the heartbeat hands the two commands out in the order they were queued
    // (same second: the order falls to the random part of the id).
    setNow(T0 + 1);
    await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, { ...PMS, external_id: 'other-hotel', reenroll: true });
    expect(await products(agent.id)).toEqual(['pms-site/other-hotel']);
    const hb = await heartbeat(agent);
    expect(hb.commands.map((c) => (c.args as { argv: string[] }).argv)).toEqual([
      ['--cloud-url', 'https://azolo-demo-pms.example'],
      ['--cloud-url', 'https://azolo-demo-pms.example', '--force'],
    ]);
  });

  it('detaches one cloud: drops only its link, queues the removal, restarts nothing', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, PMS);
    await admin(env, 'POST', `/admin/agents/${agent.id}/attach`, PUR);
    await heartbeat(agent);
    expect(await products(agent.id)).toEqual(['pms-site/azolo-demo', 'pms-site:pur/azolo-demo']);

    const res = await admin(env, 'POST', `/admin/agents/${agent.id}/detach`, { module: 'pms-site', binding: 'pur' });
    expect(res.status).toBe(202);
    const out = (await res.json()) as { command: { id: string; tool: string } };
    expect(out.command.tool).toBe('pms-enroll');
    expect(await products(agent.id)).toEqual(['pms-site/azolo-demo']);
    const hb = await heartbeat(agent);
    expect(hb.commands).toEqual([
      expect.objectContaining({ id: out.command.id, kind: 'attach', args: expect.objectContaining({ module: 'pms-site', tool: 'pms-enroll', argv: ['--binding', 'pur', '--remove'] }) }),
    ]);
    await done(agent, out.command.id);
    expect((await heartbeat(agent)).commands).toEqual([]);
    expect(JSON.stringify(env.DB.raw.prepare('SELECT * FROM admin_audit').all())).not.toContain('PUR-ONE-TIME-5520');
  });

  it('refuses what cannot work', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    const post = (body: unknown) => admin(env, 'POST', `/admin/agents/${agent.id}/attach`, body);
    // Only pms-site serves several clouds.
    expect((await post({ module: 'einvoice', secret: { DL_AGENT_EINVOICE_TOKEN: 'T' }, options: { '--platform-url': 'https://e.example' }, binding: 'x' })).status).toBe(400);
    // A bad name would become a directory name.
    for (const binding of ['../x', 'A', 'a b', '-a', 'x'.repeat(33)]) expect((await post({ ...PUR, binding })).status).toBe(400);
    // An allow-list belongs to a binding.
    const { binding: _b, ...noBinding } = PUR;
    expect((await post({ ...noBinding, ops: ['fo.hotelDate.get'] })).status).toBe(400);
    expect((await post({ ...PUR, ops: ['bad op'] })).status).toBe(400);
    expect((await admin(env, 'POST', `/admin/agents/${agent.id}/detach`, { module: 'einvoice', binding: 'x' })).status).toBe(400);
    expect((await admin(env, 'POST', `/admin/agents/${agent.id}/detach`, { module: 'pms-site', binding: 'A' })).status).toBe(400);
    expect(env.DB.raw.prepare('SELECT COUNT(*) AS n FROM commands').get()).toEqual({ n: 0 });
  });

  it('needs the admin token to detach', async () => {
    const agent = await enrollAgent(env, 'dl-bench');
    const res = await signed(env, agent, 'POST', `/admin/agents/${agent.id}/detach`, { module: 'pms-site', binding: 'pur' });
    expect(res.status).toBe(401);
  });
});
