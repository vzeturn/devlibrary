import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { clearAccessKeyCache } from '../src/lib/accessJwt';
import { rtAuditBody } from '../src/middleware/rtAuth';
import { sanitizePdaEnrollResult } from '../src/services/pdaEnroll';
import { accessSigner, type Signer } from './accessSigner';
import { admin, enrollRequest, heartbeatBody, newKeys, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

/** The shared pda.enroll contract (RT-2172), the same file the agent tests against. */
const CONTRACT = JSON.parse(readFileSync(decodeURIComponent(new URL('../../../docs/contracts/pda-enroll.json', import.meta.url).pathname), 'utf8')) as {
  rt_to_hub: { body: { kind: string; args: Record<string, unknown>; secret: Record<string, string> } };
  hub_to_agent: { kind: string; args: Record<string, unknown> };
  cases: { name: string; dry_run: boolean; tool_ok: boolean; agent_result: { state: string; dry_run: boolean; codes: string[] } }[];
};
const CODE = CONTRACT.rt_to_hub.body.secret.DL_AGENT_PDA_CODE!;

const TEAM = 'team.cloudflareaccess.com';
const RT_TOKEN = 'test-rt-token';

let env: TestEnv;
let signer: Signer;
let jwt: string;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  clearAccessKeyCache();
  env = testEnv({ RT_API_TOKEN: RT_TOKEN, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM });
  signer = await accessSigner();
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ keys: [signer.jwk] })));
  jwt = await signer.sign({ aud: ['rt-aud'], iss: `https://${TEAM}`, exp: T0 + 300, common_name: 'rt-hub-client' });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function rt(method: string, path: string, body?: unknown): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json', 'Cf-Access-Jwt-Assertion': jwt, Authorization: `Bearer ${RT_TOKEN}`, 'X-RT-User': 'alice@ops' };
  const init: RequestInit = { method, headers };
  if (body !== undefined) init.body = JSON.stringify(body);
  return Promise.resolve(app.request(`https://hub.test/rt/v1${path}`, init, env));
}

/** An agent of tenant rt-acme, enrolled with a fresh bundle that does not enable pda-sync. */
async function rtAgent(): Promise<TestAgent> {
  const mint = await rt('POST', '/bundles', { customer: 'acme', site: 'hq', modules: ['pms-site'] });
  expect(mint.status).toBe(201);
  const code = /-Code '([^']+)'/.exec(((await mint.json()) as { install_command: string }).install_command)?.[1] ?? '';
  const { keys, publicKey } = await newKeys();
  const res = await enrollRequest(env, { code, public_key: publicKey, hostname: 'ACME-FO', os: 'windows', arch: 'x86_64', version: '1.4.0', modules: ['pms-site'] });
  expect(res.status).toBe(200);
  return { id: ((await res.json()) as { agent_id: string }).agent_id, keys, publicKey };
}

interface WireCommand {
  id: string;
  kind: string;
  module?: string;
  args: Record<string, unknown>;
}

async function beat(agent: TestAgent): Promise<{ commands: WireCommand[]; config?: { body: { modules: Record<string, unknown> } } }> {
  return (await (await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'))).json()) as { commands: WireCommand[] };
}

function everythingStored(): string {
  return JSON.stringify([
    env.DB.raw.prepare('SELECT * FROM admin_audit').all(),
    env.DB.raw.prepare('SELECT id, agent_id, kind, module, args, result_output FROM commands').all(),
  ]);
}

describe('pda.enroll contract (RT-2172)', () => {
  it('takes the fixture body from RT and delivers the fixture command: the code only as args.env, once', async () => {
    const agent = await rtAgent();
    const res = await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.rt_to_hub.body);
    expect(res.status).toBe(201);
    const answer = await res.text();
    const wire = await beat(agent);
    const cmd = wire.commands.find((c) => c.kind === 'pda.enroll')!;
    expect({ kind: cmd.kind, args: cmd.args }).toEqual(CONTRACT.hub_to_agent);
    expect(cmd.module).toBeUndefined();
    setNow(T0 + 5);
    const again = await beat(agent);
    expect(again.commands).toEqual([]);
    const views = [answer, JSON.stringify(again), await (await admin(env, 'GET', `/admin/commands?agent_id=${agent.id}`)).text(), await (await rt('GET', `/commands/${cmd.id}`)).text()];
    for (const text of [...views, everythingStored()]) expect(text).not.toContain(CODE);
  });

  it.each(CONTRACT.cases.map((c) => [c.name, c] as const))('GET /commands/:id shows the agent answer of %s as state and codes only', async (_name, c) => {
    const agent = await rtAgent();
    const body = { ...CONTRACT.rt_to_hub.body, args: { ...CONTRACT.rt_to_hub.body.args, dry_run: c.dry_run } };
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, body)).json()) as { id: string };
    const delivered = (await beat(agent)).commands.find((x) => x.id === id)!;
    expect(delivered.args.env === undefined).toBe(c.dry_run);
    setNow(T0 + 5);
    const output = JSON.stringify({ module: 'pda-sync', result: c.agent_result, note: `Password=hunter2 ${CODE}` });
    const ok = c.agent_result.state === 'enrolled' || c.agent_result.state === 'preflight_ok';
    expect((await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok, output, finished_at: T0 + 5 })).status).toBe(200);
    const text = await (await rt('GET', `/commands/${id}`)).text();
    expect(JSON.parse(text)).toMatchObject({ id, kind: 'pda.enroll', status: ok ? 'succeeded' : 'failed', result: { module: 'pda-sync', ...c.agent_result } });
    for (const needle of [CODE, 'hunter2', 'note']) expect(text).not.toContain(needle);
    // Only a real enrolment switches the module on in the agent's config.
    const config = (await beat(agent)).config?.body.modules ?? {};
    expect(Object.keys(config).includes('pda-sync') && JSON.stringify(config['pda-sync']).includes('true')).toBe(c.agent_result.state === 'enrolled');
  });
});

describe('pda.enroll refusals (RT-2172)', () => {
  it('a real run needs the code; only DL_AGENT_PDA_CODE, no module, strict args; a dry run never stores the code', async () => {
    const agent = await rtAgent();
    const post = async (body: unknown) => {
      const res = await rt('POST', `/agents/${agent.id}/commands`, body);
      return [res.status, ((await res.json()) as { error?: string }).error ?? 'ok'];
    };
    const url = 'https://site1.pda.example';
    expect(await post({ kind: 'pda.enroll', args: { url, dry_run: false } })).toEqual([400, 'missing_secret']);
    expect(await post({ kind: 'pda.enroll', args: { url }, secret: { DL_AGENT_MIGRATION_TOKEN: 'x' } })).toEqual([400, 'secret_not_allowed']);
    expect(await post({ kind: 'pda.enroll', module: 'pda-sync', args: { url } })).toEqual([400, 'module_not_allowed']);
    expect(await post({ kind: 'pda.enroll', args: { url: 'http://evil.example' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'pda.enroll', args: { url, code: CODE } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'pda.enroll', args: { url, dry_run: 'yes' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'pda.enroll', args: { url }, secret: { DL_AGENT_PDA_CODE: CODE } })).toEqual([201, 'ok']);
    const dry = env.DB.raw.prepare("SELECT args, secret FROM commands WHERE kind = 'pda.enroll'").all() as { args: string; secret: string | null }[];
    expect(dry).toEqual([{ args: JSON.stringify({ url, dry_run: true, sql_admin_saved: false }), secret: null }]);
    // Not even a code sent by mistake in args reaches the audit trail or a stored row.
    expect(everythingStored()).not.toContain(CODE);
    expect(rtAuditBody(JSON.stringify({ args: { enroll_code: 'X1', 'pda-code': 'X2', code: 'X3', url } }))).not.toMatch(/X[123]/);
  });

  it('sanitizePdaEnrollResult keeps a known state, dry_run and error codes, and drops everything else', () => {
    expect(sanitizePdaEnrollResult('not json')).toBeNull();
    expect(sanitizePdaEnrollResult(JSON.stringify({ result: { state: 'hacked', dry_run: true, codes: [] } }))).toBeNull();
    expect(sanitizePdaEnrollResult(JSON.stringify({ result: { state: 'failed', codes: [] } }))).toBeNull();
    expect(
      sanitizePdaEnrollResult(JSON.stringify({ module: 'x', result: { state: 'failed', dry_run: false, codes: ['SQL_WINDOWS_AUTH_ONLY', 'lower', 'A B', 7, 'SQL_WINDOWS_AUTH_ONLY', CODE], message: 'm' } })),
    ).toEqual({ module: 'pda-sync', state: 'failed', dry_run: false, codes: ['SQL_WINDOWS_AUTH_ONLY'] });
  });
});

describe('GET /commands/:id error of a failed attach or pda.enroll (RT-2327)', () => {
  /** A tool's failing output: the real error at the end, secrets and a connection string on the way. */
  const failing = (lead: string) =>
    [
      lead,
      'x'.repeat(3000),
      `pda-enroll --url https://site1.pda.example --code ${CODE} code=${CODE}`,
      'connect Server=SQL01\\SMILE;Database=SMILE;User Id=sa;Password=hunter2;',
      'postgres://admin:s3cretpw@db.example/pda token=tok-123 Bearer abc.def.ghi',
      `[${CODE}] echoed`,
      `[REDEEM_FAILED] The cloud refused the code ${CODE}.`,
      'error: SQL_LOGIN_FAILED Login failed for user (exit 3)',
    ].join('\n');

  it('attach: a failed answer carries the scrubbed tail of the output as error, at most 2 KB', async () => {
    const agent = await rtAgent();
    const res = await rt('POST', `/agents/${agent.id}/attach`, { module: 'pda-sync', secret: { DL_AGENT_PDA_CODE: CODE }, options: { '--url': 'https://site1.pda.example' } });
    expect(res.status).toBe(202);
    const id = ((await res.json()) as { command: { id: string } }).command.id;
    await beat(agent);
    setNow(T0 + 16);
    expect((await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: false, output: failing('HEAD-MARK'), finished_at: T0 + 16 })).status).toBe(200);
    const text = await (await rt('GET', `/commands/${id}`)).text();
    const body = JSON.parse(text) as { status: string; kind: string; error?: string };
    expect(body).toMatchObject({ status: 'failed', kind: 'attach' });
    expect(body.error).toContain('SQL_LOGIN_FAILED Login failed for user (exit 3)');
    expect(body.error!.length).toBeLessThanOrEqual(2048);
    for (const needle of [CODE, 'hunter2', 's3cretpw', 'tok-123', 'abc.def.ghi', 'SQL01', 'HEAD-MARK']) expect(text).not.toContain(needle);
  });

  it('pda.enroll: a failed answer without a checked result carries error with secret-named fields redacted; a success has none', async () => {
    const agent = await rtAgent();
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.rt_to_hub.body)).json()) as { id: string };
    await beat(agent);
    setNow(T0 + 5);
    const output = JSON.stringify({ module: 'pda-sync', stderr: failing('lead'), enroll_code: CODE, connectionString: 'Data Source=SQL01;Password=hunter2', error_code: 'E42' });
    await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: false, output, finished_at: T0 + 5 });
    const text = await (await rt('GET', `/commands/${id}`)).text();
    const body = JSON.parse(text) as { status: string; error?: string };
    expect(body.status).toBe('failed');
    expect(body.error).toContain('E42');
    expect(body.error).toContain('SQL_LOGIN_FAILED');
    for (const needle of [CODE, 'hunter2', 's3cretpw', 'tok-123', 'SQL01']) expect(text).not.toContain(needle);

    const ok = (await (await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.rt_to_hub.body)).json()) as { id: string };
    await beat(agent);
    await signed(env, agent, 'POST', `/v1/commands/${ok.id}/result`, { ok: true, output: 'fine', finished_at: T0 + 6 });
    expect(await (await rt('GET', `/commands/${ok.id}`)).json()).not.toHaveProperty('error');
  });
});
