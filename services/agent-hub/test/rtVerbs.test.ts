import { readFileSync, writeFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { clearAccessKeyCache } from '../src/lib/accessJwt';
import { capOutput, MAX_RESULT_OUTPUT, verbResult } from '../src/services/rtVerbs';
import { accessSigner, type Signer } from './accessSigner';
import { enrollRequest, heartbeatBody, newKeys, setNow, signed, T0, testEnv, type TestAgent, type TestEnv } from './helpers';

/** The shared cutover verbs contract (RT-2172), the same file the agent tests against. */
interface Kind {
  rt_body: { kind: string; module?: string; args: Record<string, unknown> };
  hub_to_agent: { kind: string; module?: string; args: Record<string, unknown> };
  agent_result: Record<string, unknown> | null;
}
const CONTRACT = JSON.parse(readFileSync(decodeURIComponent(new URL('../../../docs/contracts/rt-verbs.json', import.meta.url).pathname), 'utf8')) as {
  kinds: Record<string, Kind>;
  attach: { rt_body: Record<string, unknown>; agent_argv: string[] };
};
const KINDS = Object.entries(CONTRACT.kinds);
const CODE = (CONTRACT.attach.rt_body.secret as Record<string, string>).DL_AGENT_PDA_CODE!;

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

describe('cutover verbs contract (RT-2172)', () => {
  it.each(KINDS)('%s: takes the fixture body from RT and delivers the fixture command', async (kind, k) => {
    const agent = await rtAgent();
    const res = await rt('POST', `/agents/${agent.id}/commands`, k.rt_body);
    expect(res.status).toBe(201);
    const wire = await beat(agent);
    const cmd = wire.commands.find((c) => c.kind === kind)!;
    expect(cmd).toBeDefined();
    expect({ kind: cmd.kind, args: cmd.args, ...(cmd.module ? { module: cmd.module } : {}) }).toEqual(k.hub_to_agent);
  });

  it.each(KINDS)('%s: GET /commands/:id returns the exit code and the redacted output', async (kind, k) => {
    const agent = await rtAgent();
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, k.rt_body)).json()) as { id: string };
    await beat(agent);
    setNow(T0 + 5);
    const answer = { ...(k.agent_result ?? { note: 'done' }), connection_string: 'Server=.;Password=hunter2', detail: 'login Password=hunter2;x' };
    const output = JSON.stringify(answer);
    expect((await signed(env, agent, 'POST', `/v1/commands/${id}/result`, { ok: true, output, finished_at: T0 + 5 })).status).toBe(200);
    const text = await (await rt('GET', `/commands/${id}`)).text();
    const got = JSON.parse(text) as { status: string; exit_code: number; result_output: string; kind: string };
    expect(got).toMatchObject({ id, kind, status: 'succeeded', exit_code: 0 });
    expect(text).not.toContain('hunter2');
    const parsed = JSON.parse(got.result_output) as Record<string, unknown>;
    expect(parsed.connection_string).toBe('[redacted]');
    for (const [key, value] of Object.entries(k.agent_result ?? {})) expect(parsed[key]).toEqual(value);
  });

  it('a failed answer is exit_code 1 and a tool line carries its own exit code', async () => {
    const agent = await rtAgent();
    const post = async (body: unknown) => ((await (await rt('POST', `/agents/${agent.id}/commands`, body)).json()) as { id: string }).id;
    const a = await post(CONTRACT.kinds['sql.backup']!.rt_body);
    const b = await post(CONTRACT.kinds.selftest!.rt_body);
    await beat(agent);
    setNow(T0 + 5);
    await signed(env, agent, 'POST', `/v1/commands/${a}/result`, { ok: false, output: '{"verb":"sql.backup","state":"failed","code":"NO_SPACE"}', finished_at: T0 + 5 });
    await signed(env, agent, 'POST', `/v1/commands/${b}/result`, { ok: false, output: 'selftest: exit 3\n  fail hub', finished_at: T0 + 5 });
    expect(await (await rt('GET', `/commands/${a}`)).json()).toMatchObject({ status: 'failed', exit_code: 1 });
    expect(await (await rt('GET', `/commands/${b}`)).json()).toMatchObject({ status: 'failed', exit_code: 3, result_output: 'selftest: exit 3\n  fail hub' });
  });

  it('a command that has no answer yet has no exit code', async () => {
    const agent = await rtAgent();
    const { id } = (await (await rt('POST', `/agents/${agent.id}/commands`, CONTRACT.kinds['site.survey']!.rt_body)).json()) as { id: string };
    const got = (await (await rt('GET', `/commands/${id}`)).json()) as Record<string, unknown>;
    expect(got.status).toBe('queued');
    expect(got).not.toHaveProperty('exit_code');
    expect(got).not.toHaveProperty('result_output');
  });
});

describe('cutover verbs refusals (RT-2172)', () => {
  it('args are strict per kind, only restart_module takes a module, none takes a secret', async () => {
    const agent = await rtAgent();
    const post = async (body: unknown) => {
      const res = await rt('POST', `/agents/${agent.id}/commands`, body);
      return [res.status, ((await res.json()) as { error?: string }).error ?? 'ok'];
    };
    expect(await post({ kind: 'site.survey', args: { extra: 1 } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'sql.backup', args: {} })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'sql.backup', args: { database: 'a;b' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'sql.backup', args: { database: 'SMILE_POS', dir: '\\\\srv\\share' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'sql.backup', args: { database: 'SMILE_POS', dir: 'D:\\a\\..\\b' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'iis.maintenance', args: { mode: 'maybe', site: 'MM-PDA' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'iis.maintenance', args: { mode: 'on' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'module.logs_tail', args: { module: '..' } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'module.logs_tail', args: { module: 'pda-sync', lines: 501 } })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'restart_module', args: {} })).toEqual([400, 'module_required']);
    expect(await post({ kind: 'site.survey', module: 'pda-sync', args: {} })).toEqual([400, 'module_not_allowed']);
    expect(await post({ kind: 'site.survey', args: {}, secret: { DL_AGENT_X: 'y' } })).toEqual([400, 'secret_not_allowed']);
    expect(await post({ kind: 'module.logs_tail', args: { module: 'pda-sync' } })).toEqual([201, 'ok']);
    const stored = env.DB.raw.prepare("SELECT args FROM commands WHERE kind = 'module.logs_tail'").all() as { args: string }[];
    expect(stored).toEqual([{ args: JSON.stringify({ module: 'pda-sync', lines: 100 }) }]);
  });

  it('sql.restore_test is accepted with and without scratch_db (RT-2205)', async () => {
    const agent = await rtAgent();
    const bak = 'D:\\Backups\\SMILE_POS_x_copyonly.bak';
    const post = async (body: unknown) => (await rt('POST', `/agents/${agent.id}/commands`, body)).status;
    expect(await post({ kind: 'sql.restore_test', args: { backup_path: bak, database: 'SMILE_POS' } })).toBe(201);
    expect(await post({ kind: 'sql.restore_test', args: { backup_path: bak, database: 'SMILE_POS', scratch_db: 'rt_restore_a1', tables: 'orders, dbo.lines' } })).toBe(201);
  });

  it('sql.restore_test refuses what RT would refuse (RT-2205)', async () => {
    const agent = await rtAgent();
    const bak = 'D:\\Backups\\x.bak';
    const post = async (body: unknown) => {
      const res = await rt('POST', `/agents/${agent.id}/commands`, body);
      return [res.status, ((await res.json()) as { error?: string }).error ?? 'ok'];
    };
    const bad = (args: Record<string, unknown>) => post({ kind: 'sql.restore_test', args: { backup_path: bak, database: 'SMILE_POS', ...args } });
    expect(await bad({ database: 'SmilePMS' })).toEqual([400, 'invalid_body']);
    expect(await bad({ scratch_db: 'SMILE_POS' })).toEqual([400, 'invalid_body']);
    expect(await bad({ scratch_db: 'restore_x' })).toEqual([400, 'invalid_body']);
    expect(await bad({ database: 'rt_restore_a', scratch_db: 'RT_RESTORE_A' })).toEqual([400, 'invalid_body']);
    expect(await bad({ backup_path: 'D:\\a\\..\\x.bak' })).toEqual([400, 'invalid_body']);
    expect(await bad({ backup_path: 'D:\\Backups\\x.mdf' })).toEqual([400, 'invalid_body']);
    expect(await bad({ tables: 'a,b,c,d,e,f,g,h,i,j,k' })).toEqual([400, 'invalid_body']);
    expect(await bad({ tables: 'a;drop' })).toEqual([400, 'invalid_body']);
    expect(await bad({ extra: 1 })).toEqual([400, 'invalid_body']);
    expect(await post({ kind: 'sql.restore_test', module: 'pda-sync', args: { backup_path: bak, database: 'SMILE_POS' } })).toEqual([400, 'module_not_allowed']);
  });

  it('an agent of another tenant is not reachable', async () => {
    const res = await rt('POST', '/agents/nope/commands', CONTRACT.kinds['site.survey']!.rt_body);
    expect(res.status).toBe(404);
  });
});

describe('remote attach flags and options through RT (RT-2172)', () => {
  it('passes --sql-admin-saved and --sql-instance for pda-sync; the code only as args.env', async () => {
    const agent = await rtAgent();
    const res = await rt('POST', `/agents/${agent.id}/attach`, CONTRACT.attach.rt_body);
    expect(res.status).toBe(202);
    const answer = await res.text();
    const wire = await beat(agent);
    const cmd = wire.commands.find((c) => c.kind === 'attach')!;
    expect(cmd.args).toMatchObject({ module: 'pda-sync', tool: 'pda-enroll', argv: CONTRACT.attach.agent_argv });
    expect((cmd.args.env as Record<string, string>).DL_AGENT_PDA_CODE).toBe(CODE);
    expect(answer).not.toContain(CODE);
    expect(JSON.stringify(env.DB.raw.prepare('SELECT * FROM admin_audit').all())).not.toContain(CODE);
  });

  it('refuses a flag the module does not list and a re-enrol it has no flag for', async () => {
    const agent = await rtAgent();
    const base = CONTRACT.attach.rt_body;
    const post = async (extra: Record<string, unknown>) => {
      const res = await rt('POST', `/agents/${agent.id}/attach`, { ...base, ...extra });
      return [res.status, ((await res.json()) as { error?: string }).error ?? 'ok'];
    };
    expect(await post({ flags: ['--force'] })).toEqual([400, 'unknown_flag']);
    expect(await post({ reenroll: true })).toEqual([400, 'reenroll_not_supported']);
    expect(await post({ options: { '--url': 'https://site1.pda.example', '--sql-instance': 'a'.repeat(3000) } })).toEqual([400, 'invalid_body']);
  });

  it('a module with a re-enrol flag takes reenroll through RT (einvoice: --force)', async () => {
    const agent = await rtAgent();
    const res = await rt('POST', `/agents/${agent.id}/attach`, {
      module: 'pms-site',
      secret: { DL_AGENT_PMS_CODE: 'PMS-CODE-1' },
      options: { '--cloud-url': 'https://pms.example' },
      reenroll: true,
    });
    expect(res.status).toBe(202);
    const cmd = (await beat(agent)).commands.find((c) => c.kind === 'attach')!;
    expect((cmd.args.argv as string[]).includes('--force')).toBe(true);
  });
});

describe('verbResult', () => {
  it('uses the answer exit_code, then the tool line, then ok', () => {
    expect(verbResult('{"exit_code":7}', true).exit_code).toBe(7);
    expect(verbResult('pda-sync pda-enroll: exit 2\nx', true).exit_code).toBe(2);
    expect(verbResult('plain', true).exit_code).toBe(0);
    expect(verbResult('plain', false).exit_code).toBe(1);
  });
  it('scrubs text and secret-named fields and caps the size', () => {
    expect(verbResult('Server=.;Password=hunter2', true).result_output).not.toContain('hunter2');
    expect(verbResult(JSON.stringify({ token: 'abc', n: 1 }), true).result_output).toBe('{"token":"[redacted]","n":1}');
    expect(verbResult('x'.repeat(70000), true).result_output.length).toBe(60000);
  });
  it('cuts a long text on a character boundary and a long JSON answer into valid JSON', () => {
    const emoji = '\u{1F600}'; // two UTF-16 units
    const cut = verbResult('a' + emoji.repeat(40000), true).result_output;
    expect(cut.length).toBeLessThanOrEqual(60000);
    expect(cut.charCodeAt(cut.length - 1) >= 0xd800 && cut.charCodeAt(cut.length - 1) <= 0xdbff).toBe(false);
    const big = JSON.stringify({ lines: Array.from({ length: 5000 }, (_, i) => `line ${i} ${emoji}`.repeat(2)) });
    const out = verbResult(big, true).result_output;
    expect(out.length).toBeLessThanOrEqual(60000);
    const parsed = JSON.parse(out) as { truncated: boolean; original_length: number; head: string };
    expect(parsed.truncated).toBe(true);
    expect(parsed.original_length).toBe(big.length);
    expect(parsed.head.length).toBeGreaterThan(50000);
    const last = parsed.head.charCodeAt(parsed.head.length - 1);
    expect(last >= 0xd800 && last <= 0xdbff).toBe(false);
  });
});


// RT-3590 slice 12: capOutput/verbResult output captured from the TS original stays byte-equal (CAPTURE_GOLDEN=1 rewrites it from the old TS).
const GOLDEN_URL = decodeURIComponent(new URL('./golden/rtVerbs.json', import.meta.url).pathname);
const M = MAX_RESULT_OUTPUT, E = '\ud83d\ude00', a = (n: number, c = 'a'): string => c.repeat(n);
const CAPS: [string, boolean][] = [['', false], ['short', true], [a(M), true], [a(M + 1), false], [a(M + 1), true], [a(M * 3), true], [E.repeat(M), false], [E.repeat(M), true], ['x' + E.repeat(M), false], ['x' + E.repeat(M), true], [a(M - 1001) + E + a(M), false], [a(M - 1001) + E + a(M), true], [a(M - 1000) + E + a(M), true], ['"\\\n\r\t\b\f\u0001\u001f\u007f\u2028é€'.repeat(M / 8), true], ['"'.repeat(M), true], ['\n'.repeat(M + 5), true], ['\u0001'.repeat(M + 5), true], ['é'.repeat(M + 5), true], [JSON.stringify({ a: a(M * 2) }), true], [JSON.stringify([E.repeat(M)]), true]];
const VERBS: [string, boolean][] = [['', true], ['', false], ['plain', true], ['plain', false], ['{"exit_code":3}', true], ['{"exit_code":0}', false], ['{"exit_code":-1,"x":1}', true], ['{"exit_code":1.0}', true], ['{"exit_code":1e2}', true], ['{"exit_code":1.5}', true], ['{"exit_code":"7"}', true], ['{"exit_code":null}', false], ['{"exit_code":2,"exit_code":9}', true], ['[1,2]', true], ['null', false], ['7', true], ['"s"', true], ['{"exit_code":123456789012}', true], ['{"exit_code":1e300}', true], ['{"exit_code":-0}', true], ['tool: exit 5', true], ['tool: exit 5\nmore: exit 6', false], ['tool: exit -12 trailing', true], ['a: exit 1: exit 2', true], ['tool: exit 123456', true], ['tool: exit 12345', true], ['tool: exit 12a', true], ['tool: exit 1_', true], ['tool: exit -', true], ['tool: exit 99999.5', true], ['tool: exit 7\r\nx', true], ['\ntool: exit 4', true], ['tool:exit 4', true], ['tool: exit  4', true], ['tool: exit 4é', true], ['tool: exit 4-', false], ['x: exit 12345678: exit 3', true], ['x: exit 3 y: exit 123456', true], ['{"password":"hunter2","exit_code":4}', true], ['{"a":{"b":["token=abc",{"api_key":"k","n":1}]},"exit_code":8}', false], ['Password=secret; Data Source=x', true], ['Authorization: Bearer abc.def', false], ['db: exit 2 Pwd=zzz', true], ['{"connection_string":"Server=a;Password=p","exit_code":1}', true], ['{"exit_code":0,"out":"' + a(M * 2) + '"}', true], ['{"exit_code":6,"out":"' + a(M * 2) + '"}', false], ['log: exit 9\n' + a(M * 2), true], ['log: exit 9\n' + a(M * 2), false], ['{"exit_code":0,"e":"' + E.repeat(M) + '"}', true]];
/** Short answers verbatim; long ones as length plus FNV-1a over every UTF-16 unit (keeps the golden small). */
const digest = (s: string): string => (s.length <= 200 ? s : `#${s.length}:${[...s].reduce((h, _, i) => Math.imul(h ^ s.charCodeAt(i), 0x01000193) >>> 0, 0x811c9dc5).toString(16)}`);
const now = () => ({ caps: CAPS.map(([t, j]) => digest(capOutput(t, j))), verbs: VERBS.map(([o, ok]) => ({ ...verbResult(o, ok), result_output: digest(verbResult(o, ok).result_output) })) });

describe('rt verbs output golden (RT-3590 slice 12)', () => {
  it('is byte-equal to the TS original', () => {
    if (process.env.CAPTURE_GOLDEN) {
      if (process.env.CI) throw new Error('CAPTURE_GOLDEN must not run in CI');
      return writeFileSync(GOLDEN_URL, JSON.stringify(now()));
    }
    expect(JSON.stringify(now())).toBe(JSON.stringify(JSON.parse(readFileSync(GOLDEN_URL, 'utf8'))));
  });
});
