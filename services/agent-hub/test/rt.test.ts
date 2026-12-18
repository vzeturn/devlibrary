import { readFileSync, writeFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { DEMO_MODULES } from '../src/domain/demo';
import { clearAccessKeyCache } from '../src/lib/accessJwt';
import { RT_SECRET_COMMANDS, rtUpdateLane, sanitizeDiagnosticsResult, sanitizeMigrateResult, sanitizeSurvey } from '../src/routes/rt';
import { REDACTED } from '../src/middleware/adminAudit';
import { rtAuditBody } from '../src/middleware/rtAuth';
import { accessSigner, type Signer } from './accessSigner';
import {
  admin,
  ADMIN,
  enrollAgent,
  enrollRequest,
  heartbeatBody,
  newKeys,
  setNow,
  signed,
  T0,
  testEnv,
  type TestAgent,
  type TestEnv,
} from './helpers';

const TEAM = 'team.cloudflareaccess.com';
const RT_TOKEN = 'test-rt-token';
const BASE = 'https://hub.test';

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

interface CallOptions {
  access?: string | null;
  bearer?: string | null;
  user?: string;
  base?: string;
}

function rt(method: string, path: string, body?: unknown, opt: CallOptions = {}): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  const access = opt.access === undefined ? jwt : opt.access;
  const bearer = opt.bearer === undefined ? RT_TOKEN : opt.bearer;
  if (access) headers['Cf-Access-Jwt-Assertion'] = access;
  if (bearer) headers.Authorization = `Bearer ${bearer}`;
  headers['X-RT-User'] = opt.user ?? 'alice@ops';
  const init: RequestInit = { method, headers };
  if (body !== undefined) init.body = typeof body === 'string' ? body : JSON.stringify(body);
  return Promise.resolve(app.request(`${opt.base ?? BASE}/rt/v1${path}`, init, env));
}

interface Bundle {
  bundle_id: string;
  install_command: string;
  deploy_url: string;
  expires_at: number;
}

async function mint(body: Record<string, unknown> = {}): Promise<Bundle> {
  const res = await rt('POST', '/bundles', { customer: 'acme', site: 'hq', modules: ['pda-sync', 'pms-site'], ...body });
  expect(res.status).toBe(201);
  expect(res.headers.get('Cache-Control')).toBe('no-store');
  return (await res.json()) as Bundle;
}

function codeOf(installCommand: string): string {
  const m = /-Code '([^']+)'/.exec(installCommand);
  if (!m?.[1]) throw new Error(`no code in ${installCommand}`);
  return m[1];
}

async function enrollWith(code: string): Promise<Response> {
  const { publicKey } = await newKeys();
  return enrollRequest(env, { code, public_key: publicKey, hostname: 'ACME-FO', os: 'windows', arch: 'x86_64', version: '1.4.0', modules: ['pda-sync'] });
}

/** Enrols an agent with a fresh bundle; returns it signed and ready. */
async function bundleAgent(): Promise<{ agent: TestAgent; bundle: Bundle; code: string }> {
  const bundle = await mint();
  const code = codeOf(bundle.install_command);
  const { keys, publicKey } = await newKeys();
  const res = await enrollRequest(env, { code, public_key: publicKey, hostname: 'ACME-FO', os: 'windows', arch: 'x86_64', version: '1.4.0', modules: ['pda-sync'] });
  expect(res.status).toBe(200);
  const { agent_id } = (await res.json()) as { agent_id: string };
  return { agent: { id: agent_id, keys, publicKey }, bundle, code };
}

interface AuditRow {
  actor: string;
  method: string;
  path: string;
  body: string | null;
  status: number | null;
  error: string | null;
}

function rtAudit(): AuditRow[] {
  return env.DB.raw.prepare(`SELECT actor, method, path, body, status, error FROM admin_audit WHERE path LIKE '/rt/v1/%' ORDER BY id`).all() as unknown as AuditRow[];
}

describe('/rt/v1 auth (RT-1931)', () => {
  it('needs an Access token for the RT application (403) and then its own Bearer (401)', async () => {
    expect((await rt('GET', '/bundles/x', undefined, { access: null })).status).toBe(403);
    expect((await rt('GET', '/bundles/x', undefined, { access: 'forged.jwt.token' })).status).toBe(403);
    const other = await signer.sign({ aud: ['mcp-aud'], iss: `https://${TEAM}`, exp: T0 + 300, common_name: 'x' });
    expect((await rt('GET', '/bundles/x', undefined, { access: other })).status).toBe(403);
    const expired = await signer.sign({ aud: ['rt-aud'], iss: `https://${TEAM}`, exp: T0 - 600, common_name: 'x' });
    expect((await rt('GET', '/bundles/x', undefined, { access: expired })).status).toBe(403);

    const none = await rt('GET', '/bundles/x', undefined, { bearer: null });
    expect(none.status).toBe(401);
    expect(none.headers.get('WWW-Authenticate')).toBe('Bearer');
    expect((await rt('GET', '/bundles/x', undefined, { bearer: 'wrong' })).status).toBe(401);
    expect((await rt('GET', '/bundles/x', undefined, { bearer: ADMIN })).status).toBe(401);
    expect((await rt('GET', '/bundles/x')).status).toBe(404);
    // Refused calls never reach the audit trail; only the authenticated one does.
    expect(rtAudit().map((r) => r.status)).toEqual([404]);
  });

  it('fails closed without the Access config or the token, or when the token is the admin token', async () => {
    env = testEnv({ RT_API_TOKEN: RT_TOKEN, ACCESS_TEAM_DOMAIN: TEAM });
    expect((await rt('GET', '/bundles/x')).status).toBe(403);
    env = testEnv({ RT_API_TOKEN: RT_TOKEN, RT_ACCESS_AUD: 'rt-aud' });
    expect((await rt('GET', '/bundles/x')).status).toBe(403);
    env = testEnv({ RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM });
    expect((await rt('GET', '/bundles/x')).status).toBe(401);
    env = testEnv({ RT_API_TOKEN: ADMIN, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM });
    expect((await rt('GET', '/bundles/x', undefined, { bearer: ADMIN })).status).toBe(401);
    // The shared-token check trims both sides.
    env = testEnv({ ADMIN_TOKEN: `  ${RT_TOKEN}\n`, RT_API_TOKEN: RT_TOKEN, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM });
    expect((await rt('GET', '/bundles/x')).status).toBe(401);
    env = testEnv({ MCP_TOKEN: RT_TOKEN, RT_API_TOKEN: ` ${RT_TOKEN} `, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM });
    expect((await rt('GET', '/bundles/x')).status).toBe(401);
  });

  it('logs one structured line per refusal, without any header value', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    await rt('GET', '/bundles/x', undefined, { access: null });
    await rt('GET', '/bundles/x', undefined, { access: 'forged.jwt.token' });
    await rt('GET', '/bundles/x', undefined, { bearer: null });
    await rt('GET', '/bundles/x', undefined, { bearer: 'wrong-secret-value' });
    const lines = warn.mock.calls.map((c) => JSON.parse(String(c[0])) as Record<string, unknown>);
    expect(lines.map((l) => [l.event, l.status, l.reason, l.path])).toEqual([
      ['rt_auth_refused', 403, 'access_missing', '/rt/v1/bundles/x'],
      ['rt_auth_refused', 403, 'access_invalid', '/rt/v1/bundles/x'],
      ['rt_auth_refused', 401, 'bearer_missing', '/rt/v1/bundles/x'],
      ['rt_auth_refused', 401, 'bearer_invalid', '/rt/v1/bundles/x'],
    ]);
    const all = JSON.stringify(warn.mock.calls);
    for (const needle of ['wrong-secret-value', 'forged.jwt.token', RT_TOKEN]) expect(all).not.toContain(needle);
    warn.mockRestore();
  });

  it('the RT token opens nothing else, and /rt/v1 is not served on the fallback host', async () => {
    const res = await app.request(`${BASE}/admin/tenants`, { headers: { Authorization: `Bearer ${RT_TOKEN}`, 'Cf-Access-Jwt-Assertion': jwt } }, env);
    expect(res.status).toBe(401);
    env = testEnv({ RT_API_TOKEN: RT_TOKEN, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM, MCP_TOKEN: 'mcp' });
    const mcp = await app.request(`${BASE}/mcp`, { method: 'POST', headers: { Authorization: `Bearer ${RT_TOKEN}` }, body: '{}' }, env);
    expect(mcp.status).toBe(401);
    env = testEnv({ RT_API_TOKEN: RT_TOKEN, RT_ACCESS_AUD: 'rt-aud', ACCESS_TEAM_DOMAIN: TEAM, HUB_URLS: `${BASE},https://fallback.test` });
    expect((await rt('POST', '/bundles', { customer: 'acme', site: 'hq', modules: ['pda-sync'] }, { base: 'https://fallback.test' })).status).toBe(404);
  });
});

describe('POST /rt/v1/bundles', () => {
  it('answers a usable install command once; the code enrols one agent and is refused the second time', async () => {
    const bundle = await mint();
    expect(bundle.install_command).toContain(`${BASE}/install.ps1`);
    expect(bundle.expires_at).toBe(T0 + 86400);
    const code = codeOf(bundle.install_command);
    expect(bundle.deploy_url).toBe(`${BASE}/deploy#code=${encodeURIComponent(code)}`);
    expect(Object.keys(bundle).sort()).toEqual(['bundle_id', 'deploy_url', 'expires_at', 'install_command', 'modules', 'site_id', 'tenant_id']);

    const first = await enrollWith(code);
    expect(first.status).toBe(200);
    const enrolled = (await first.json()) as { tenant: string; site: string; config: { body: { modules: Record<string, unknown> } } };
    expect(enrolled).toMatchObject({ tenant: 'rt-acme', site: 'hq' });
    expect(enrolled.config.body.modules).toEqual({ 'pda-sync': { enabled: true }, 'pms-site': { enabled: true } });

    const second = await enrollWith(code);
    expect(second.status).toBe(403);
    expect(await second.json()).toEqual({ error: 'enroll_code_invalid' });
  });

  it('validates the ids, the modules and the TTL (default 24 h, at most 7 days)', async () => {
    const bad = async (body: Record<string, unknown>) =>
      (await rt('POST', '/bundles', { customer: 'acme', site: 'hq', modules: ['pda-sync'], ...body })).status;
    expect(await bad({ customer: '../x' })).toBe(400);
    expect(await bad({ customer: 'a'.repeat(62) })).toBe(400);
    expect(await bad({ site: 'a b' })).toBe(400);
    expect(await bad({ modules: [] })).toBe(400);
    expect(await bad({ modules: ['nope'] })).toBe(400);
    expect(await bad({ modules: ['pda-sync', 'pda-sync'] })).toBe(400);
    expect(await bad({ ttl_seconds: 7 * 86400 + 1 })).toBe(400);
    expect(await bad({ code: 'MINE' })).toBe(400);
    expect((await mint({ ttl_seconds: 7 * 86400 })).expires_at).toBe(T0 + 7 * 86400);
  });

  it('a new mint for the same tenant + site revokes the earlier unused code, not other sites', async () => {
    const old = await mint();
    const otherSite = await mint({ site: 'branch' });
    setNow(T0 + 1);
    const fresh = await mint();
    expect((await enrollWith(codeOf(old.install_command))).status).toBe(403);
    const oldView = (await (await rt('GET', `/bundles/${old.bundle_id}`)).json()) as { revoked: boolean; used: boolean };
    expect(oldView).toMatchObject({ revoked: true, used: false });
    expect((await enrollWith(codeOf(otherSite.install_command))).status).toBe(200);
    expect((await enrollWith(codeOf(fresh.install_command))).status).toBe(200);
  });

  it('two mints in the same second: only the newest code stays live', async () => {
    const first = await mint();
    const second = await mint();
    expect(second.bundle_id).not.toBe(first.bundle_id);
    expect((await enrollWith(codeOf(first.install_command))).status).toBe(403);
    expect((await (await rt('GET', `/bundles/${first.bundle_id}`)).json()) as unknown).toMatchObject({ revoked: true });
    expect((await enrollWith(codeOf(second.install_command))).status).toBe(200);
  });

  it('keeps an existing rt tenant as it is (no demo flag reset)', async () => {
    expect((await admin(env, 'PUT', '/admin/tenants/rt-acme', { name: 'Acme Hotels', demo: true })).status).toBe(200);
    await mint();
    const { tenants } = (await (await admin(env, 'GET', '/admin/tenants')).json()) as { tenants: { id: string; name: string; demo: number }[] };
    expect(tenants.find((t) => t.id === 'rt-acme')).toMatchObject({ name: 'Acme Hotels', demo: 1 });
  });
});

describe('GET /rt/v1/bundles/:id', () => {
  it('before use: not used, no agent, the requested modules not enrolled; never the code', async () => {
    const bundle = await mint();
    const res = await rt('GET', `/bundles/${bundle.bundle_id}`);
    expect(res.status).toBe(200);
    const text = await res.text();
    expect(text).not.toContain(codeOf(bundle.install_command));
    expect(JSON.parse(text)).toMatchObject({
      used: false,
      revoked: false,
      expires_at: T0 + 86400,
      agent_id: null,
      version: null,
      last_seen: null,
      modules: [
        { module: 'pda-sync', health: 'not_enrolled' },
        { module: 'pms-site', health: 'not_enrolled' },
      ],
    });
  });

  it('after enrolment: agent id, version, last seen and module health from its heartbeat', async () => {
    const { agent, bundle, code } = await bundleAgent();
    setNow(T0 + 30);
    expect((await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.2'))).status).toBe(200);
    const res = await rt('GET', `/bundles/${bundle.bundle_id}`);
    const text = await res.text();
    expect(text).not.toContain(code);
    expect(JSON.parse(text)).toMatchObject({
      used: true,
      revoked: false,
      agent_id: agent.id,
      version: '1.4.2',
      last_seen: T0 + 30,
      modules: [
        { module: 'pda-sync', health: 'running' },
        { module: 'pms-site', health: 'not_reported' },
      ],
    });
  });

  it('answers 404 for an unknown id and for a code of a tenant that is not rt-', async () => {
    expect((await rt('GET', '/bundles/nope')).status).toBe(404);
    await admin(env, 'PUT', '/admin/tenants/acme', { name: 'Acme' });
    const minted = await admin(env, 'POST', '/admin/enroll-codes', { tenant_id: 'acme', site_id: 'hq' });
    const { id } = (await minted.json()) as { id: string };
    expect((await rt('GET', `/bundles/${id}`)).status).toBe(404);
  });
});

describe('/rt/v1/agents/:id', () => {
  it('queues only the allow-listed commands; anything else is 400 command_not_allowed', async () => {
    const { agent } = await bundleAgent();
    for (const kind of ['iis.survey', 'migrate.run', 'migrate.status', 'update_now', 'collect_diagnostics', 'selftest']) {
      const res = await rt('POST', `/agents/${agent.id}/commands`, { kind, args: {} });
      expect(res.status).toBe(201);
    }
    // restart_module needs the module (RT-2191).
    expect((await rt('POST', `/agents/${agent.id}/commands`, { kind: 'restart_module', args: {} })).status).toBe(400);
    expect((await rt('POST', `/agents/${agent.id}/commands`, { kind: 'restart_module', module: 'arrival', args: {} })).status).toBe(201);
    for (const kind of ['attach', 'sys.ping', 'IIS.SURVEY', '']) {
      const res = await rt('POST', `/agents/${agent.id}/commands`, { kind, args: {} });
      expect(res.status).toBe(400);
      expect(await res.json()).toMatchObject({ error: 'command_not_allowed' });
    }
    const queued = (await (await admin(env, 'GET', `/admin/commands?agent_id=${agent.id}`)).json()) as { commands: { kind: string }[] };
    expect(queued.commands.map((c) => c.kind).sort()).toEqual(['collect_diagnostics', 'iis.survey', 'migrate.run', 'migrate.status', 'restart_module', 'selftest', 'update_now']);
  });

  it('RT-2172: an adopted non-rt agent is reachable; an unadopted or revoked one is not', async () => {
    const other = await enrollAgent(env, 'acme');
    const cmd = (id: string) => rt('POST', `/agents/${id}/commands`, { kind: 'update_now', args: {} });
    expect((await cmd(other.id)).status).toBe(404);
    expect((await rt('POST', '/agents/nope/adopt')).status).toBe(404);
    const adopt = await rt('POST', `/agents/${other.id}/adopt`);
    expect(adopt.status).toBe(200);
    expect((await rt('POST', `/agents/${other.id}/adopt`)).status).toBe(200);
    const res = await cmd(other.id);
    expect(res.status).toBe(201);
    const { id } = (await res.json()) as { id: string };
    expect((await rt('GET', `/commands/${id}`)).status).toBe(200);
    expect((await rt('GET', `/agents/${other.id}/survey/iis`)).status).toBe(200);
    const stranger = await enrollAgent(env, 'acme');
    expect((await cmd(stranger.id)).status).toBe(404);
    expect((await rt('GET', `/commands/${id}`, undefined, { bearer: null })).status).toBeGreaterThanOrEqual(401);
  });

  it('refuses agents outside rt- tenants (404) as if unknown', async () => {
    const other = await enrollAgent(env, 'acme');
    expect((await rt('POST', `/agents/${other.id}/commands`, { kind: 'update_now', args: {} })).status).toBe(404);
    expect((await rt('GET', `/agents/${other.id}/survey/iis`)).status).toBe(404);
    expect((await rt('POST', `/agents/${other.id}/attach`, { module: 'speaker' })).status).toBe(404);
    expect((await rt('GET', '/agents/nope/survey/iis')).status).toBe(404);
  });

  it('serves the latest successful IIS survey sanitized, or survey null', async () => {
    const { agent } = await bundleAgent();
    expect(await (await rt('GET', `/agents/${agent.id}/survey/iis`)).json()).toEqual({ agent_id: agent.id, survey: null });
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, { kind: 'iis.survey', args: {} })).json()) as { id: string };
    const beat = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'));
    expect(((await beat.json()) as { commands: { id: string }[] }).commands.map((c) => c.id)).toEqual([id]);
    const output = JSON.stringify({
      sites: [{ name: 'PDA', path: 'C:\\inetpub\\pda', connectionString: 'Server=x;Database=d;User Id=sa;Password=hunter2', note: 'pwd=s3cret;x=1' }],
      api_key: 'abc',
    });
    setNow(T0 + 5);
    expect((await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: true, output, finished_at: T0 + 5 })).status).toBe(200);
    const res = await rt('GET', `/agents/${agent.id}/survey/iis`);
    const text = await res.text();
    expect(text).not.toContain('hunter2');
    expect(text).not.toContain('s3cret');
    expect(JSON.parse(text)).toEqual({
      agent_id: agent.id,
      command_id: id,
      received_at: T0 + 5,
      survey: { sites: [{ name: 'PDA', path: 'C:\\inetpub\\pda', connectionString: '[redacted]', note: 'pwd=[redacted];x=1' }], api_key: '[redacted]' },
    });
    expect(sanitizeSurvey('Data Source=.;Password="a;b";')).toBe('Data Source=.;Password="[redacted]";');
    const extra = JSON.stringify(sanitizeSurvey({ binding: 'ApiKey=abc123', header: 'Authorization: Bearer xyz.987', note: 'token=t0k3n' }));
    for (const needle of ['abc123', 'xyz.987', 't0k3n']) expect(extra).not.toContain(needle);
    expect(extra).toContain('ApiKey=[redacted]');
    expect(extra).toContain('Bearer [redacted]');
  });

  it('attach wraps remote attach; the secret rides only in the command, never in audit or later answers', async () => {
    const { agent, bundle, code } = await bundleAgent();
    const res = await rt('POST', `/agents/${agent.id}/attach`, {
      module: 'arrival',
      external_id: 'acme-hq',
      secret: { DL_AGENT_ARRIVAL_TOKEN: 'ARR-ONE-TIME-9911', DL_AGENT_ARRIVAL_PMS: 'Server=x;Password=hunter2' },
      options: { '--cloud-url': 'https://checkin.example' },
    });
    expect(res.status).toBe(202);
    const answer = await res.text();
    expect(JSON.parse(answer)).toMatchObject({ agent_id: agent.id, module: 'arrival', command: { tool: 'arrival-enroll' } });
    expect((await rt('POST', `/agents/${agent.id}/attach`, { module: 'arrival', reenroll: true })).status).toBe(400);

    const beat = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'));
    const wire = (await beat.json()) as { commands: { kind: string; args: { env?: Record<string, string> } }[] };
    expect(wire.commands.find((c) => c.kind === 'attach')?.args.env).toEqual({
      DL_AGENT_ARRIVAL_TOKEN: 'ARR-ONE-TIME-9911',
      DL_AGENT_ARRIVAL_PMS: 'Server=x;Password=hunter2',
    });

    const later = [
      answer,
      await (await rt('GET', `/bundles/${bundle.bundle_id}`)).text(),
      await (await rt('GET', `/agents/${agent.id}/survey/iis`)).text(),
      JSON.stringify(rtAudit()),
    ].join('\n');
    for (const needle of [code, 'hunter2', 'Password=', 'ARR-ONE-TIME-9911']) expect(later).not.toContain(needle);
  });
});

/** The shared migrate.run contract (ADR 0014), the same file the agent and RT test against. */
const CONTRACT = JSON.parse(readFileSync(decodeURIComponent(new URL('../../../docs/contracts/migrate-run.json', import.meta.url).pathname), 'utf8')) as {
  rt_to_hub: { body: { kind: string; args: Record<string, unknown>; secret: Record<string, string> } };
  hub_to_agent: { kind: string; args: Record<string, unknown> };
};

describe('/rt/v1 migrate.run contract (ADR 0014)', () => {
  it('takes the fixture body from RT and delivers the fixture command to the agent: secret only as args.env, once', async () => {
    const { agent } = await bundleAgent();
    const token = CONTRACT.rt_to_hub.body.secret.DL_AGENT_MIGRATION_TOKEN!;
    const res = await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.rt_to_hub.body);
    expect(res.status).toBe(201);
    const answer = await res.text();

    const beat = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'));
    const wire = (await beat.json()) as { commands: { id: string; kind: string; module?: string; args: unknown }[] };
    const cmd = wire.commands.find((c) => c.kind === 'migrate.run')!;
    expect({ kind: cmd.kind, args: cmd.args }).toEqual(CONTRACT.hub_to_agent);
    expect(cmd.module).toBeUndefined();

    setNow(T0 + 5);
    const again = (await (await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'))).json()) as { commands: unknown[] };
    const later = [answer, JSON.stringify(again), JSON.stringify(rtAudit()), await (await admin(env, 'GET', `/admin/commands?agent_id=${agent.id}`)).text()].join('\n');
    expect(later).not.toContain(token);
  });

  it('refuses a secret on another kind, a name outside DL_AGENT_ and a value of two lines', async () => {
    const { agent } = await bundleAgent();
    const post = (body: unknown) => rt('POST', `/agents/${agent.id}/commands`, body);
    const r1 = await post({ kind: 'update_now', args: {}, secret: { DL_AGENT_MIGRATION_TOKEN: 'x' } });
    expect([r1.status, ((await r1.json()) as { error: string }).error]).toEqual([400, 'secret_not_allowed']);
    expect((await post({ kind: 'migrate.run', args: {}, secret: { PATH: 'x' } })).status).toBe(400);
    expect((await post({ kind: 'migrate.run', args: {}, secret: { DL_AGENT_MIGRATION_TOKEN: 'a\nb' } })).status).toBe(400);
    expect((await post({ kind: 'migrate.run', args: {}, secret: {} })).status).toBe(400);
    expect((await post({ kind: 'migrate.run', args: {}, secret: 'bare-token' })).status).toBe(400);
  });
});

describe('GET /rt/v1/commands/:id (RT-2153)', () => {
  it('follows a migrate.run from queued to leased to succeeded, with state and numeric counts only', async () => {
    const { agent } = await bundleAgent();
    const token = CONTRACT.rt_to_hub.body.secret.DL_AGENT_MIGRATION_TOKEN!;
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.rt_to_hub.body)).json()) as { id: string };
    expect(await (await rt('GET', `/commands/${id}`)).json()).toMatchObject({ id, agent_id: agent.id, kind: 'migrate.run', status: 'queued' });
    await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'));
    expect(await (await rt('GET', `/commands/${id}`)).json()).toMatchObject({ status: 'leased' });
    const output = JSON.stringify({
      module: 'arrival',
      result: { state: 'dry_run_ok', dry_run: true, counts: { settings: 8, email: 1, 'bad key': 3, note: 'Password=hunter2' }, message: 'Password=hunter2', at: T0 + 5, status_saved: true },
      leak: token,
    });
    setNow(T0 + 5);
    expect((await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: true, output, finished_at: T0 + 5 })).status).toBe(200);
    const res = await rt('GET', `/commands/${id}`);
    const text = await res.text();
    expect(JSON.parse(text)).toMatchObject({ id, status: 'succeeded', finished_at: T0 + 5, result: { module: 'arrival', state: 'dry_run_ok', dry_run: true, counts: { settings: 8, email: 1 }, at: T0 + 5 } });
    for (const needle of [token, 'hunter2', 'bad key', 'leak', 'message', 'env']) expect(text).not.toContain(needle);
  });

  it('a failed answer is failed with no result; a delivered command without an answer stays leased', async () => {
    const { agent } = await bundleAgent();
    const failed = (await (await rt('POST', `/agents/${agent.id}/commands`, { kind: 'migrate.run', args: {} })).json()) as { id: string };
    const stale = (await (await rt('POST', `/agents/${agent.id}/commands`, { kind: 'update_now', args: {} })).json()) as { id: string };
    await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0'));
    setNow(T0 + 5);
    await signed(env, agent, 'POST', `/v1/commands/${failed.id}/result`, { ok: false, output: 'boom Password=hunter2', finished_at: T0 + 5 });
    const res = await rt('GET', `/commands/${failed.id}`);
    const text = await res.text();
    expect(JSON.parse(text)).toMatchObject({ status: 'failed' });
    expect(JSON.parse(text)).not.toHaveProperty('result');
    expect(text).not.toContain('hunter2');
    expect(await (await rt('GET', `/commands/${stale.id}`)).json()).toMatchObject({ status: 'leased' });
  });

  it('answers 404 for an unknown id and for a command of a tenant that is not rt-', async () => {
    const other = await enrollAgent(env, 'acme');
    const { id } = (await (await admin(env, 'POST', '/admin/commands', { agent_id: other.id, kind: 'update_now', args: {} })).json()) as { id: string };
    const res = await rt('GET', `/commands/${id}`);
    expect(res.status).toBe(404);
    expect(await res.json()).toMatchObject({ error: 'command_not_found' });
    expect((await rt('GET', '/commands/nope')).status).toBe(404);
    expect((await rt('GET', `/commands/${id}`, undefined, { bearer: null })).status).toBe(401);
  });

  it('sanitizeMigrateResult keeps state words and numbers, drops everything else', async () => {
    const { sanitizeMigrateResult } = await import('../src/routes/rt');
    expect(sanitizeMigrateResult('migrate.run', 'not json')).toBeNull();
    expect(sanitizeMigrateResult('migrate.run', JSON.stringify({ result: { state: 'hacked', counts: {} } }))).toBeNull();
    expect(sanitizeMigrateResult('update_now', JSON.stringify({ result: { state: 'done' } }))).toBeNull();
    expect(
      sanitizeMigrateResult('migrate.status', JSON.stringify({ modules: { arrival: { state: 'never_run', counts: {} }, pda: { state: 'done', counts: { rows: 4, s: 'x' }, message: 'm' } } })),
    ).toEqual({ modules: { pda: { state: 'done', counts: { rows: 4 } } } });
  });
});

describe('GET /rt/v1/modules (RT-2176)', () => {
  it('refuses without the Access token or the Bearer', async () => {
    expect((await rt('GET', '/modules', undefined, { access: null })).status).toBe(403);
    expect((await rt('GET', '/modules', undefined, { bearer: null })).status).toBe(401);
    expect((await rt('GET', '/modules', undefined, { bearer: ADMIN })).status).toBe(401);
  });

  it('lists every DEMO_MODULES entry with names only, and audits the call', async () => {
    const res = await rt('GET', '/modules');
    expect(res.status).toBe(200);
    const text = await res.text();
    const body = JSON.parse(text) as { modules: Array<Record<string, unknown>> };
    expect(body.modules.map((m) => m.module)).toEqual(DEMO_MODULES.map((m) => m.module));
    expect(Object.keys(body.modules[0]!)).toEqual(['module', 'product', 'setup', 'secrets', 'options', 'flags', 'reenroll', 'dirs', 'note']);
    const einvoice = body.modules.find((m) => m.module === 'einvoice') as { secrets: Array<Record<string, unknown>> };
    expect(einvoice.secrets[0]).toEqual({ from: 'DL_AGENT_DEMO_EINVOICE_TOKEN', required: true, what: expect.any(String) });
    expect(text).not.toContain('"to"');
    expect(rtAudit().slice(-1).map((r) => [r.method, r.path, r.status])).toEqual([['GET', '/rt/v1/modules', 200]]);
  });
});

describe('/rt/v1 audit', () => {
  it('writes one row per authenticated call, successes and refusals, with actor rt:<user>', async () => {
    const bundle = await mint();
    await rt('GET', `/bundles/${bundle.bundle_id}`, undefined, { user: 'bob.smith' });
    await rt('GET', '/bundles/missing', undefined, { user: 'bad user!' });
    await rt('POST', '/bundles', { customer: '../x', site: 'hq', modules: ['pda-sync'] }, { user: 'alice@ops' });
    await rt('GET', '/bundles/x', undefined, { bearer: 'wrong' });
    const rows = rtAudit();
    expect(rows.map((r) => [r.actor, r.method, r.path, r.status, r.error])).toEqual([
      ['rt:alice@ops', 'POST', '/rt/v1/bundles', 201, null],
      ['rt:bob.smith', 'GET', '/rt/v1/bundles/:id', 200, null],
      ['rt:unknown', 'GET', '/rt/v1/bundles/:id', 404, 'bundle_not_found'],
      ['rt:alice@ops', 'POST', '/rt/v1/bundles', 400, 'invalid_body'],
    ]);
    expect(JSON.parse(rows[0]?.body ?? 'null')).toEqual({
      access: 'service-token:rt-hub-client',
      body: JSON.stringify({ customer: 'acme', site: 'hq', modules: ['pda-sync', 'pms-site'] }),
    });
    expect(JSON.parse(rows[1]?.body ?? 'null')).toEqual({ access: 'service-token:rt-hub-client', body: null });
    expect(JSON.stringify(rows)).not.toContain(codeOf(bundle.install_command));
  });

  it('never stores a connection string from command args or attach options', async () => {
    const { agent } = await bundleAgent();
    expect((await rt('POST', `/agents/${agent.id}/commands`, { kind: 'migrate.run', args: { connection_string: 'Server=db;Database=pos;Password=x', steps: [{ target: 'uid=sa;database=fo' }] } })).status).toBe(201);
    await rt('POST', `/agents/${agent.id}/attach`, {
      module: 'arrival',
      secret: { DL_AGENT_ARRIVAL_TOKEN: 'ARR-1' },
      options: { '--cloud-url': 'https://checkin.example', '--pms': 'Data Source=fo;Initial Catalog=SMILE_FO;Integrated Security=SSPI' },
    });
    const audit = JSON.stringify(rtAudit());
    for (const needle of ['Server=db', 'Data Source=fo', 'SMILE_FO', 'uid=sa', 'Password=']) expect(audit).not.toContain(needle);
    expect(audit).toContain('migrate.run');
    expect(audit).toContain('https://checkin.example');
  });

  it('records who minted the bundle as rt:<user>, without a product link', async () => {
    const { agent, bundle } = await bundleAgent();
    expect(env.DB.raw.prepare('SELECT minted_by FROM enroll_codes WHERE id = ?').get(bundle.bundle_id)).toEqual({ minted_by: 'rt:alice@ops' });
    expect(env.DB.raw.prepare('SELECT COUNT(*) AS n FROM product_links WHERE agent_id = ?').get(agent.id)).toEqual({ n: 0 });
  });

  it('a bundle whose stored config is unreadable lists no requested modules', async () => {
    const bundle = await mint();
    env.DB.raw.prepare('UPDATE enroll_codes SET config = ? WHERE id = ?').run('{not json', bundle.bundle_id);
    const err = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const res = await rt('GET', `/bundles/${bundle.bundle_id}`);
    expect(res.status).toBe(200);
    expect(((await res.json()) as { modules: unknown[] }).modules).toEqual([]);
    expect(err.mock.calls.some((c) => String(c[0]).includes('rt_bundle_config_unreadable'))).toBe(true);
    err.mockRestore();
  });

  it('redacts every connection string form, by content or by field name', () => {
    const variants = [
      'postgres://u:p@h/db',
      'postgresql://user:pass@host:5432/db',
      'mssql://sa:pw@host/db',
      'mongodb+srv://app:s3@cluster.example/x',
      'redis://:hunter@cache:6379',
      'Host=h;Username=u;Port=5432',
      'Provider=SQLOLEDB;Address=h;Trusted_Connection=yes',
      'Addr=10.0.0.1;Initial  Catalog=x',
      'Network Address=fo;Data  Source=x',
    ];
    for (const v of variants) {
      expect(JSON.parse(rtAuditBody(JSON.stringify({ args: { target: v, list: [v] } })) ?? 'null')).toEqual({ args: { target: REDACTED, list: [REDACTED] } });
    }
    expect(JSON.parse(rtAuditBody(JSON.stringify({ connectionStringPos: 'anything', note: 'https://checkin.example/path' })) ?? 'null')).toEqual({
      connectionStringPos: REDACTED,
      note: 'https://checkin.example/path',
    });
    // A body that is not JSON (a form) holding a connection string is not kept at all.
    expect(rtAuditBody('kind=x&cs=Server=db;Database=pos')).toBe(REDACTED);
    expect(rtAuditBody('kind=x&note=plain')).toBe('kind=x&note=plain');
  });

  it('round 4: passwords with a slash, URL-encoded forms, connection-string keys, databasename and jdbc', () => {
    for (const v of ['postgres://u:p/w@h/db', 'Driver={x};DatabaseName=pos', 'jdbc:sqlserver://fo;databaseName=x']) {
      expect(JSON.parse(rtAuditBody(JSON.stringify({ target: v })) ?? 'null')).toEqual({ target: REDACTED });
    }
    for (const form of ['cs=Server%3Ddb%3BDatabase%3Dpos%3BPassword%3Ds3', 'cs=postgres%3A%2F%2Fu%3Ap%40h%2Fdb', 'cs=Data+Source%3Dfo', 'cs=%E0%A4%A']) {
      expect(rtAuditBody(form)).toBe(REDACTED);
    }
    expect(rtAuditBody('kind=x&note=a+b%20c')).toBe('kind=x&note=a+b%20c');
    const keyed = JSON.parse(rtAuditBody(JSON.stringify({ kind: 'migrate.run', args: { 'Server=db;Password=s3': true, plain: 1 } })) ?? 'null') as {
      args: Record<string, unknown>;
    };
    expect(keyed).toEqual({ kind: 'migrate.run', args: { [`${REDACTED}#0`]: REDACTED, plain: 1 } });
  });

  it('GET /agents lists agents read-only with products and module states, no hostname or metrics, and needs the bearer', async () => {
    const agent = await enrollAgent(env, 'acme-hotel');
    await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.2.3', { modules: [{ name: 'pda-sync', state: 'degraded', detail: 'Password=hunter2 failed', restarts: 0, metrics: { rows_out: 1 } }] }));
    const res = await rt('GET', '/agents');
    expect(res.status).toBe(200);
    const body = (await res.json()) as { agents: Record<string, unknown>[] };
    const a = body.agents.find((x) => x.id === agent.id);
    expect(a).toMatchObject({ tenant_id: 'acme-hotel', version: '1.2.3', online: true, products: [], heartbeat: { modules: [{ name: 'pda-sync', state: 'degraded' }] } });
    expect(Object.keys(a ?? {}).sort()).toEqual(['channel', 'heartbeat', 'id', 'last_seen_at', 'online', 'pinned_version', 'products', 'site_id', 'tenant_id', 'version']);
    const text = JSON.stringify(body);
    expect(text).not.toContain('hunter2');
    expect(text).not.toContain('FO-SERVER');
    expect(text).not.toContain('rows_out');
    expect(((await (await rt('GET', '/agents?tenant_id=other')).json()) as { agents: unknown[] }).agents).toEqual([]);
    expect((await rt('GET', '/agents', undefined, { bearer: null })).status).toBe(401);
    expect((await rt('POST', '/agents', {})).status).toBeGreaterThanOrEqual(400);
  });

  it('GET /agents gives each agent the channel it reports and its local version pin (RT-2099)', async () => {
    const pinned = await enrollAgent(env, 'acme-hotel');
    await signed(env, pinned, 'POST', '/v1/heartbeat', heartbeatBody(pinned, '1.4.2', { channel: 'canary', update_pin: '1.4.2', update_blocked: 'pinned' }));
    const plain = await enrollAgent(env, 'acme-hotel');
    await signed(env, plain, 'POST', '/v1/heartbeat', heartbeatBody(plain, '1.4.3', { update_pin: 'not a version' }));
    const silent = await enrollAgent(env, 'acme-hotel');
    const body = (await (await rt('GET', '/agents')).json()) as { agents: { id: string; channel: unknown; pinned_version: unknown }[] };
    const lane = (id: string) => body.agents.find((x) => x.id === id);
    expect(lane(pinned.id)).toMatchObject({ channel: 'canary', pinned_version: '1.4.2' });
    expect(lane(plain.id)).toMatchObject({ channel: 'stable', pinned_version: null });
    expect(lane(silent.id)).toMatchObject({ channel: 'stable', pinned_version: null });
  });

  it('stores a route template, or /rt/v1/* for any other path, and still audits the call', async () => {
    const { agent } = await bundleAgent();
    await rt('GET', `/agents/${agent.id}/survey/iis`);
    await rt('POST', `/agents/${agent.id}/commands`, { kind: 'update_now', args: {} });
    await rt('GET', '/agents/postgres:%2F%2Fu:p@h%2Fdb/survey/iis');
    await rt('GET', '/Server=db;Password=s3');
    const rows = rtAudit();
    expect(rows.slice(-4).map((r) => [r.path, r.status])).toEqual([
      ['/rt/v1/agents/:id/survey/iis', 200],
      ['/rt/v1/agents/:id/commands', 201],
      ['/rt/v1/*', 404],
      ['/rt/v1/*', 404],
    ]);
    await rt('GET', '/commands/nope');
    expect(rtAudit().slice(-1).map((r) => [r.path, r.status])).toEqual([['/rt/v1/commands/:id', 404]]);
    const text = JSON.stringify(rows);
    for (const needle of ['postgres', 'Server=db', 's3', agent.id]) expect(text).not.toContain(needle);
  });

  it('URL-encoded JSON values are redacted; a lone % is plain text', () => {
    expect(JSON.parse(rtAuditBody('{"target":"Server%3Ddb%3BPassword%3Ds3"}') ?? 'null')).toEqual({ target: REDACTED });
    expect(JSON.parse(rtAuditBody('{"note":"50% off","plus":"a+b"}') ?? 'null')).toEqual({ note: '50% off', plus: 'a+b' });
    expect(rtAuditBody('note=50% off')).toBe('note=50% off');
    expect(rtAuditBody('note=50%25 off&x=a+b')).toBe('note=50%25 off&x=a+b');
    expect(rtAuditBody('note=50% off&cs=Server%3Ddb')).toBe(REDACTED);
  });

  it('the audit path never keeps the query string', async () => {
    await rt('GET', '/bundles/x?cs=postgres://u:p@h/db');
    const rows = rtAudit();
    expect(rows.at(-1)?.path).toBe('/rt/v1/bundles/:id');
    expect(JSON.stringify(rows)).not.toContain('postgres');
  });

  it('a non-JSON body with a connection string is stored redacted in the audit row', async () => {
    const res = await rt('POST', '/bundles', 'kind=x&cs=Server=db;Database=pos');
    expect(res.status).toBe(400);
    const row = rtAudit().at(-1);
    expect(JSON.parse(row?.body ?? 'null')).toEqual({ access: 'service-token:rt-hub-client', body: REDACTED });
    expect(JSON.stringify(rtAudit())).not.toContain('Server=db');
  });

  it('the public deploy page never names the RT operator of a bundle', async () => {
    const bundle = await mint();
    const res = await app.request(`${BASE}/deploy/status`, { method: 'POST', body: JSON.stringify({ code: codeOf(bundle.install_command) }) }, env);
    expect(res.status).toBe(200);
    const text = await res.text();
    expect(text).not.toContain('alice');
    expect(JSON.parse(text)).toMatchObject({ state: 'waiting', product: null, site: 'hq' });
  });

  it('an agent attaching with a code whose config is unreadable gets no modules, not a 500', async () => {
    const { agent } = await bundleAgent();
    const other = await mint({ site: 'branch' });
    env.DB.raw.prepare('UPDATE enroll_codes SET config = ? WHERE id = ?').run('{not json', other.bundle_id);
    const err = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const res = await signed(env, agent, 'POST', '/v1/attach', { code: codeOf(other.install_command) });
    expect(res.status).toBeLessThan(500);
    expect(err.mock.calls.some((c) => String(c[0]).includes('enroll_code_config_unreadable'))).toBe(true);
    err.mockRestore();
  });

  it('refuses the call when the audit row cannot be written', async () => {
    env.DB.raw.exec('DROP TABLE admin_audit');
    const res = await rt('POST', '/bundles', { customer: 'acme', site: 'hq', modules: ['pda-sync'] });
    expect(res.status).toBe(503);
    expect(await res.json()).toEqual({ error: 'audit_unavailable' });
    expect(env.DB.raw.prepare('SELECT COUNT(*) AS n FROM enroll_codes').get()).toEqual({ n: 0 });
  });
});

describe('RT-2191 diagnostics', () => {
  it('collect_diagnostics shows the bundle id, size and sha256 only; secret commands are unchanged', () => {
    const sha = 'a'.repeat(64);
    const out = JSON.stringify({ uploaded: { id: 'b1', r2_key: 'diag/secret/path', size: 1234, sha256: sha }, diagnostics: { token: 'x' } });
    expect(sanitizeDiagnosticsResult(out, true)).toEqual({ status: 'uploaded', bundle: { id: 'b1', size: 1234, sha256: sha } });
    expect(sanitizeDiagnosticsResult(JSON.stringify({ upload_error: 'boom', diagnostics: {} }), false)).toEqual({ status: 'upload_failed' });
    expect(sanitizeDiagnosticsResult('not json', true)).toEqual({ status: 'upload_failed' });
    expect(sanitizeDiagnosticsResult('{"diagnostics":{}}', true)).toEqual({ status: 'upload_failed' });
    expect([...RT_SECRET_COMMANDS]).toEqual(['migrate.run', 'pda.enroll']);
  });
});

// RT-3590 slice 14: rt route decisions captured from the TS original stay byte-equal (CAPTURE_GOLDEN=1 rewrites it from the old TS).
// Inputs (fake tokens only) live in golden/rtRoutePort.inputs.json; route answers carry status, Cache-Control, Content-Type and body (uuids numbered).
const ROUTE_GOLDEN = decodeURIComponent(new URL('./golden/rtRoutePort.json', import.meta.url).pathname);
const PORT = JSON.parse(readFileSync(ROUTE_GOLDEN.replace('.json', '.inputs.json'), 'utf8')) as {
  MIG: [string, string][];
  DIAG: [string, boolean][];
  HB: unknown[];
  BEATS: Record<string, unknown>[];
  KINDS: [string, boolean][];
};

async function routeAnswers(): Promise<unknown> {
  const seen = new Map<string, string>();
  const norm = (s: string): string =>
    s.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, (u) => seen.get(u) ?? (seen.set(u, `<uuid${seen.size}>`), seen.get(u) as string)).replace(/-Code '[^']+'/g, "-Code '<code>'").replace(/code=[^&"\s]+/g, 'code=<code>');
  const log: unknown[] = [];
  const rec = async (res: Promise<Response> | Response): Promise<void> => void log.push(await (async (r: Response) => [r.status, r.headers.get('Cache-Control'), r.headers.get('Content-Type'), norm(await r.text())])(await res));
  const queue = async (id: string, body: unknown): Promise<{ id: string }> => (await (await rt('POST', `/agents/${id}/commands`, body)).json()) as { id: string };
  const beat = (agent: TestAgent, extra: Record<string, unknown> = {}): Promise<Response> => signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.4.0', extra));
  const unused = await mint({ modules: ['pda-sync', 'arrival'] });
  const { agent, bundle } = await bundleAgent();
  const get = (p: string): Promise<Response> => rt('GET', p);
  for (const p of [`/bundles/${unused.bundle_id}`, `/bundles/${bundle.bundle_id}`, '/bundles/nope']) await rec(get(p));
  for (const extra of PORT.BEATS) for (const p of [null, `/bundles/${bundle.bundle_id}`, '/agents', '/agents?tenant_id=rt-acme']) await rec(p ? get(p) : beat(agent, extra));
  for (const q of ['bad!', '', 'x'.repeat(65)]) await rec(get(`/agents?tenant_id=${q}`));
  for (const id of ['bad!', 'x'.repeat(65), 'missing']) for (const r of [get(`/commands/${id}`), rt('POST', `/agents/${id}/commands`, { kind: 'update_now', args: {} }), rt('POST', `/agents/${id}/adopt`, {}), get(`/agents/${id}/survey/iis`)]) await rec(r);
  for (const [kind, secret] of PORT.KINDS) await rec(rt('POST', `/agents/${agent.id}/commands`, { kind, args: {}, ...(kind === 'restart_module' ? { module: 'arrival' } : {}), ...(secret ? { secret: { DL_AGENT_TOKEN: 'fake-token-000' } } : {}) }));
  for (const body of [{ kind: 'update_now', args: {}, extra: 1 }, '{bad']) await rec(rt('POST', `/agents/${agent.id}/commands`, body));
  await rec(rt('POST', `/agents/${agent.id}/adopt`, {}));
  const routes = log.splice(0);
  // Every command kind answered, leased, failed and expired.
  for (const [kind, output] of PORT.MIG) {
    const { id } = await queue(agent.id, { kind: ['migrate.run', 'migrate.status'].includes(kind) ? kind : 'migrate.run', args: {}, ...(kind === 'migrate.run' ? { secret: { DL_AGENT_TOKEN: 'fake-token-000' } } : {}) });
    await rec(get(`/commands/${id}`));
    await beat(agent, {});
    await rec(get(`/commands/${id}`));
    for (const ok of [true, false]) { await rec(signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok, output, finished_at: T0 })); await rec(get(`/commands/${id}`)); }
  }
  for (const [output, ok] of PORT.DIAG) {
    const { id } = await queue(agent.id, { kind: 'collect_diagnostics', args: {} });
    await beat(agent, {});
    await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok, output, finished_at: T0 });
    await rec(get(`/commands/${id}`));
  }
  const stale = await queue(agent.id, { kind: 'update_now', args: {} });
  setNow(T0 + 7200);
  for (const r of [get(`/commands/${stale.id}`), admin(env, 'GET', `/admin/commands?agent_id=${agent.id}`), admin(env, 'GET', `/admin/agents/${agent.id}`), admin(env, 'GET', '/admin/agents')]) await rec(r);
  for (const text of ['x'.repeat(128 * 1024), 'x'.repeat(128 * 1024 + 1), 'é'.repeat(64 * 1024 + 1), '{}']) await rec(admin(env, 'PUT', '/admin/test-runs/s1', text));
  return { migrate: PORT.MIG.map(([k, o]) => sanitizeMigrateResult(k, o)), diag: PORT.DIAG.map(([o, ok]) => sanitizeDiagnosticsResult(o, ok)), lane: PORT.HB.map((hb) => rtUpdateLane(hb)), routes, answered: log };
}

describe('rt route decisions (RT-3590 slice 14)', () => {
  it('answers byte-equal to the TS original', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    try {
      const got = await routeAnswers();
      if (process.env.CAPTURE_GOLDEN === '1') writeFileSync(ROUTE_GOLDEN, JSON.stringify(got));
      expect(got).toEqual(JSON.parse(readFileSync(ROUTE_GOLDEN, 'utf8')));
    } finally {
      warn.mockRestore();
      error.mockRestore();
    }
  });
});
