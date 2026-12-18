import { readFileSync, writeFileSync } from 'node:fs';
import { Hono } from 'hono';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { requireRtToken, rtActor, rtRouteTemplate } from '../src/middleware/rtAuth';
import { app } from '../src/index';
import { callTool, READ_TOOLS, type ToolContext } from '../src/services/mcpTools';
import { accessSigner } from './accessSigner';
import { clearAccessKeyCache } from '../src/lib/accessJwt';
import { admin, enrollAgent, heartbeatBody, setNow, signed, T0, testEnv, type TestEnv } from './helpers';

const MCP = 'test-mcp-token';
let env: TestEnv;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv({ MCP_TOKEN: MCP });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function rpc(body: unknown, token: string | null = MCP): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (token) headers.Authorization = `Bearer ${token}`;
  return Promise.resolve(app.request('https://hub.test/mcp', { method: 'POST', headers, body: JSON.stringify(body) }, env));
}

async function call(name: string, args: Record<string, unknown> = {}): Promise<{ text: string; isError?: boolean; json: () => unknown }> {
  const res = await rpc({ jsonrpc: '2.0', id: 7, method: 'tools/call', params: { name, arguments: args } });
  expect(res.status).toBe(200);
  const out = (await res.json()) as { result: { content: { text: string }[]; isError?: boolean } };
  const text = out.result.content[0]?.text ?? '';
  return { text, isError: out.result.isError, json: () => JSON.parse(text) as unknown };
}

const RUN = {
  commit: 'abcdef1234567',
  branch: 'main',
  ran_at: T0 - 60,
  duration_ms: 4200,
  command: 'pnpm test',
  runner: 'cloud',
  typecheck: 'pass',
  files: { passed: 24, failed: 0, skipped: 0 },
  tests: { passed: 230, failed: 0, skipped: 10 },
  failures: [],
};

describe('/mcp ops console', () => {
  it('needs its own token; the admin token or none is refused, and no token configured locks it', async () => {
    expect((await rpc({ jsonrpc: '2.0', id: 1, method: 'ping' }, null)).status).toBe(401);
    expect((await rpc({ jsonrpc: '2.0', id: 1, method: 'ping' }, 'test-admin-token')).status).toBe(401);
    env = testEnv();
    expect((await rpc({ jsonrpc: '2.0', id: 1, method: 'ping' })).status).toBe(401);
  });

  it('speaks MCP: initialize, notifications, tools/list with read-only tools, unknown method', async () => {
    const init = (await (await rpc({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18' } })).json()) as {
      result: { protocolVersion: string; capabilities: unknown };
    };
    expect(init.result).toMatchObject({ protocolVersion: '2025-06-18', capabilities: { tools: {} } });
    expect((await rpc({ jsonrpc: '2.0', method: 'notifications/initialized' })).status).toBe(202);
    const list = (await (await rpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' })).json()) as { result: { tools: { name: string }[] } };
    expect(list.result.tools.map((t) => t.name)).toEqual(READ_TOOLS);
    expect(READ_TOOLS).toEqual(expect.arrayContaining(['hub_test_results', 'repo_file', 'repo_list', 'admin_get']));
    const unknown = (await (await rpc({ jsonrpc: '2.0', id: 3, method: 'resources/list' })).json()) as { error: { code: number } };
    expect(unknown.error.code).toBe(-32601);
    expect((await rpc('not json at all')).status).toBe(400);
  });

  it('list_admin_audit filters by path, actor and since, newest first, with a hard limit cap (RT-2649)', async () => {
    const add = (at: number, actor: string, path: string) =>
      env.DB.raw.prepare("INSERT INTO admin_audit (at, actor, method, path, body, status) VALUES (?, ?, 'POST', ?, NULL, 200)").run(at, actor, path);
    add(T0 - 100, 'admin-token', '/admin/releases/dl-agent/1.0.0/promote');
    add(T0 - 50, 'jane.doe@example.com', '/admin/releases/dl-agent/1.0.1/promote');
    add(T0 - 10, 'admin-token', '/admin/commands');
    const rows = async (args: Record<string, unknown>) => ((await call('list_admin_audit', args)).json() as { audit: { at: number; actor: string }[] }).audit;
    expect((await rows({ path: 'promote' })).map((r) => r.at)).toEqual([T0 - 50, T0 - 100]);
    expect((await rows({ actor: 'jane.doe@example.com' })).map((r) => r.actor)).toEqual(['j***@example.com']);
    expect((await rows({ since: T0 - 50 })).map((r) => r.at)).toEqual([T0 - 10, T0 - 50]);
    expect(await rows({ limit: 1 })).toHaveLength(1);
    for (let i = 0; i < 120; i++) add(T0, 'admin-token', '/admin/commands');
    expect(await rows({})).toHaveLength(20);
    expect(await rows({ limit: 100000 })).toHaveLength(100);
    for (const bad of [{ limit: 0 }, { limit: 'all' }, { since: 'yesterday' }, { since: -1 }]) expect((await call('list_admin_audit', bad)).isError).toBe(true);
  });

  it('list_admin_audit returns only allow-listed fields: no secrets, free text or e-mail addresses (RT-2649)', async () => {
    const body = JSON.stringify({ force: true, tenant_id: 't1', reason: 'call Jane 0901234567', manifest: 'SIGNED', password: 'hunter2', site_id: 'bob@example.com' });
    const insert = env.DB.raw.prepare("INSERT INTO admin_audit (at, actor, method, path, body, status, error) VALUES (?, ?, 'POST', ?, ?, ?, ?)");
    insert.run(T0 - 3, 'service-token:0123456789abcdef.access', '/admin/tenants/bob@example.com/hold', body, 409, 'gate_failed');
    insert.run(T0 - 2, 'jane.doe@example.com', '/admin/commands', '{"manifest":"SIGNED…[cut]', 500, 'D1_ERROR: row bob@example.com Bearer abc.def');
    insert.run(T0 - 1, 'somebody else', '/admin/commands', null, null, null);
    const out = await call('list_admin_audit');
    for (const leak of ['hunter2', 'SIGNED', '0901234567', 'bob@', 'jane.doe', '89abcdef', 'abc.def', 'somebody']) expect(out.text).not.toContain(leak);
    expect((out.json() as { audit: unknown[] }).audit).toMatchObject([
      { actor: '[redacted]', body: null, body_omitted: false, error: null, status: null },
      { actor: 'j***@example.com', body: null, body_omitted: true, error: '[omitted]', status: 500 },
      { actor: 'service-token:01234567…', path: '/admin/tenants/b***@example.com/hold', body: { force: true, tenant_id: 't1' }, body_omitted: true, error: 'gate_failed' },
    ]);
  });

  it('get_project_ops lists the live tools with their access class and says what it cannot read (RT-2649)', async () => {
    const out = await call('get_project_ops');
    const ops = out.json() as { mcp_tools: { name: string; access: string }[]; handover: { available: boolean }; handover_history: { available: boolean } };
    expect(ops.mcp_tools.map((t) => t.name)).toEqual(READ_TOOLS);
    expect(ops.mcp_tools.every((t) => t.access === 'read')).toBe(true);
    expect(ops.handover.available).toBe(false);
    expect(ops.handover_history.available).toBe(false);
    for (const secret of [MCP, 'test-admin-token']) expect(out.text).not.toContain(secret);
  });

  it('hub_test_results reads the runs published with the admin API, newest first', async () => {
    expect(await (await call('hub_test_results')).json()).toMatchObject({ runs: [], note: expect.stringContaining('test:publish') });
    expect((await admin(env, 'PUT', '/admin/test-runs/agent-hub', RUN)).status).toBe(201);
    const failed = { ...RUN, commit: 'bbbbbbb', tests: { passed: 229, failed: 1, skipped: 10 }, failures: [{ file: 'test/x.test.ts', name: 'x > y', message: 'expected 1 to be 2' }] };
    expect(await (await admin(env, 'PUT', '/admin/test-runs/agent-hub', failed)).json()).toMatchObject({ ok: false });
    const out = (await (await call('hub_test_results', { limit: 2 })).json()) as { runs: { commit: string; ok: boolean }[] };
    expect(out.runs.map((r) => [r.commit, r.ok])).toEqual([
      ['bbbbbbb', false],
      ['abcdef1234567', true],
    ]);
    expect((await admin(env, 'PUT', '/admin/test-runs/agent-hub', { ...RUN, commit: 'not-a-sha' })).status).toBe(400);
    expect((await admin(env, 'PUT', '/admin/test-runs/Bad Suite', RUN)).status).toBe(400);
  });

  it('keeps the last 20 runs of a suite', async () => {
    for (let i = 0; i < 22; i++) await admin(env, 'PUT', '/admin/test-runs/agent-hub', { ...RUN, ran_at: T0 + i });
    expect(env.DB.raw.prepare("SELECT COUNT(*) AS n FROM test_runs WHERE suite = 'agent-hub'").get()).toEqual({ n: 20 });
  });

  it('admin_get and the named tools read the admin API; writes, downloads and other paths are refused', async () => {
    const agent = await enrollAgent(env, 'mnb');
    const audited = env.DB.raw.prepare('SELECT COUNT(*) AS n FROM admin_audit').get();
    const agents = (await (await call('list_agents', { tenant_id: 'mnb' })).json()) as { status: number; body: { agents: { id: string }[] } };
    expect(agents.status).toBe(200);
    expect(agents.body.agents.map((a) => a.id)).toEqual([agent.id]);
    expect(((await (await call('get_agent', { agent_id: agent.id })).json()) as { status: number }).status).toBe(200);
    expect(((await (await call('admin_get', { path: '/admin/releases' })).json()) as { status: number }).status).toBe(200);
    for (const path of ['/admin/diagnostics/x/download', '/admin/', '/admin', '/v1/heartbeat', '/admin/../v1/x']) {
      expect((await call('admin_get', { path })).isError, path).toBe(true);
    }
    expect((await call('get_agent', { agent_id: '../tenants' })).isError).toBe(true);
    expect((await call('no_such_tool')).isError).toBe(true);
    // Nothing reached the audit trail: every call was a GET.
    expect(env.DB.raw.prepare('SELECT COUNT(*) AS n FROM admin_audit').get()).toEqual(audited);
  });

  it('repo_file, repo_list and repo_commits read the public repository on main', async () => {
    const seen: string[] = [];
    vi.stubGlobal('fetch', async (input: RequestInfo | URL) => {
      const url = String(input);
      seen.push(url);
      if (url.includes('raw.githubusercontent.com') && url.endsWith('/README.md')) return new Response('# DevLibrary\n');
      if (url.includes('/contents/crates')) return Response.json([{ name: 'dl-agent', path: 'crates/dl-agent', type: 'dir', size: 0, sha: 'x' }]);
      if (url.includes('/commits?')) return Response.json([{ sha: 'abc', commit: { message: 'feat: x\n\nbody', author: { date: '2026-11-20T00:00:00Z' } } }]);
      return new Response('nope', { status: 404 });
    });
    expect(await (await call('repo_file', { path: 'README.md' })).json()).toMatchObject({ ref: 'main', text: '# DevLibrary\n' });
    expect(seen[0]).toBe('https://raw.githubusercontent.com/vzeturn/devlibrary/main/README.md');
    expect(await (await call('repo_list', { path: 'crates' })).json()).toMatchObject({ entries: [{ name: 'dl-agent', type: 'dir' }] });
    expect(await (await call('repo_commits', { limit: 1 })).json()).toEqual([{ sha: 'abc', date: '2026-11-20T00:00:00Z', subject: 'feat: x' }]);
    expect((await call('repo_file', { path: 'missing.md' })).isError).toBe(true);
    // Rate-limited API: the listing comes from jsDelivr's flat file list.
    vi.stubGlobal('fetch', async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('https://api.github.com/')) return new Response('rate limited', { status: 403 });
      if (url.startsWith('https://data.jsdelivr.com/v1/packages/gh/vzeturn/devlibrary@main')) {
        return Response.json({ files: [{ name: '/crates/dl-agent/README.md', size: 9 }, { name: '/crates/dl-agent/src/lib.rs', size: 5 }, { name: '/crates/Cargo.toml', size: 3 }, { name: '/README.md', size: 1 }] });
      }
      return new Response('nope', { status: 404 });
    });
    expect(await (await call('repo_list', { path: 'crates' })).json()).toEqual({
      path: 'crates',
      ref: 'main',
      source: 'jsdelivr',
      entries: [
        { name: 'Cargo.toml', path: 'crates/Cargo.toml', type: 'file', size: 3 },
        { name: 'dl-agent', path: 'crates/dl-agent', type: 'dir', size: 0 },
      ],
    });
    expect((await call('repo_list', { path: 'nothing' })).isError).toBe(true);
    expect((await call('repo_file', { path: '../../etc/passwd' })).isError).toBe(true);
  });

  it('repo_pull and repo_commit read one pull request and one commit, patches capped', async () => {
    const seen: string[] = [];
    vi.stubGlobal('fetch', async (input: RequestInfo | URL) => {
      const url = String(input);
      seen.push(url);
      if (url.endsWith('/pulls/65')) {
        return Response.json({ title: 'feat: x', state: 'closed', merged: true, merged_at: '2026-11-19T00:00:00Z', merge_commit_sha: 'm1', body: 'why', head: { ref: 'feat', sha: 'h1' }, base: { ref: 'main', sha: 'b1' } });
      }
      if (url.includes('/pulls/65/files')) return Response.json([{ filename: 'docs/report.md', status: 'added', additions: 3, deletions: 0, patch: 'x'.repeat(5000) }]);
      if (url.endsWith('/commits/f241daf')) {
        return Response.json({ sha: 'f241daf000', commit: { message: 'fix: y', author: { date: '2026-11-19T01:00:00Z' } }, parents: [{ sha: 'p1' }], files: [{ filename: 'a.rs', status: 'modified', additions: 1, deletions: 1, patch: '@@ -1 +1 @@' }] });
      }
      return new Response('nope', { status: 404 });
    });
    const pr = (await (await call('repo_pull', { number: 65 })).json()) as { merged: boolean; head: { sha: string }; files: { path: string; patch: string }[] };
    expect(pr).toMatchObject({ number: 65, merged: true, head: { sha: 'h1' }, base: { ref: 'main' } });
    expect(pr.files[0]?.path).toBe('docs/report.md');
    expect(pr.files[0]?.patch.endsWith('…[truncated]')).toBe(true);
    expect(seen).toContain('https://api.github.com/repos/vzeturn/devlibrary/pulls/65/files?per_page=100');
    expect(await (await call('repo_commit', { sha: 'f241daf' })).json()).toMatchObject({ sha: 'f241daf000', message: 'fix: y', parents: ['p1'], files: [{ path: 'a.rs', patch: '@@ -1 +1 @@' }] });
    expect((await call('repo_pull', { number: 9 })).isError).toBe(true);
    expect((await call('repo_pull', { number: 'x' })).isError).toBe(true);
    expect((await call('repo_commit', { sha: 'main; rm' })).isError).toBe(true);
  });

  it('falls back to the commit feed and .patch files when the GitHub API is rate-limited', async () => {
    const atom = (n: number, sha: string, subject: string) =>
      `<entry><id>tag:github.com,2008:Grit::Commit/${sha}</id><title>\n  ${subject}\n</title><updated>2026-11-20T0${n}:00:00Z</updated></entry>`;
    const feed = `<feed>${atom(2, 'e'.repeat(40), 'Merge pull request #65 from vzeturn/cloud/rt-0258')}${atom(1, 'f'.repeat(40), 'fix: a &amp; b')}</feed>`;
    const patch = [
      `From ${'a'.repeat(40)} Mon Sep 17 00:00:00 2001`,
      'Subject: [PATCH 1/2] feat(dl-log): scrub URL credentials, JWTs and more secret',
      ' field names',
      '---',
      'diff --git a/crates/dl-log/README.md b/crates/dl-log/README.md',
      `From ${'b'.repeat(40)} Mon Sep 17 00:00:00 2001`,
      'Subject: [PATCH 2/2] docs: report',
      'diff --git a/docs/plans/report.md b/docs/plans/report.md',
    ].join('\n');
    const seen: string[] = [];
    vi.stubGlobal('fetch', async (input: RequestInfo | URL) => {
      const url = String(input);
      seen.push(url);
      if (url.startsWith('https://api.github.com/')) return new Response('rate limited', { status: 403 });
      if (url === 'https://github.com/vzeturn/devlibrary/commits/main.atom') return new Response(feed);
      if (url === 'https://patch-diff.githubusercontent.com/raw/vzeturn/devlibrary/pull/65.patch') return new Response(patch);
      if (url === 'https://github.com/vzeturn/devlibrary/commit/f241daf.patch') return new Response(patch);
      return new Response('nope', { status: 404 });
    });
    expect(await (await call('repo_commits', { limit: 2 })).json()).toEqual([
      { sha: 'e'.repeat(40), date: '2026-11-20T02:00:00Z', subject: 'Merge pull request #65 from vzeturn/cloud/rt-0258', source: 'atom' },
      { sha: 'f'.repeat(40), date: '2026-11-20T01:00:00Z', subject: 'fix: a & b', source: 'atom' },
    ]);
    expect(await (await call('repo_pull', { number: 65 })).json()).toMatchObject({
      number: 65,
      source: 'patch',
      merged: true,
      merge_commit: 'e'.repeat(40),
      head: { sha: 'b'.repeat(40) },
      commits: [
        { sha: 'a'.repeat(40), subject: 'feat(dl-log): scrub URL credentials, JWTs and more secret field names' },
        { sha: 'b'.repeat(40), subject: 'docs: report' },
      ],
      files: [{ path: 'crates/dl-log/README.md' }, { path: 'docs/plans/report.md' }],
    });
    expect(await (await call('repo_commit', { sha: 'f241daf' })).json()).toMatchObject({ source: 'patch', sha: 'a'.repeat(40), files: [{ path: 'crates/dl-log/README.md' }, { path: 'docs/plans/report.md' }] });
    expect((await call('repo_pull', { number: 9 })).isError).toBe(true);
    expect(seen.every((u) => !u.includes('token'))).toBe(true);
  });

  it('agent_survey shows where the SQL login came from and how each database signed in', async () => {
    const agent = await enrollAgent(env, 'mnb');
    expect((await call('agent_survey', { agent_id: agent.id })).json()).toMatchObject({ status: 404 });
    const survey = {
      host: { version: 'Windows Server 2008 R2', nt_version: '6.1.7601' },
      login_source: 'the old Check-In agent (C:/Program Files/MM-Arrival Agent/appsettings.Production.json)',
      databases: {
        SMILE_FO: {
          engine: { name: 'SQL Server 2008 R2', major: 10 },
          login: 'smile',
          transport: 'tls1.0',
          session: { auth_scheme: 'SQL', tds: '7.3B', server_port: 1433, instance: 'SMILE', encryption: 'login_only', tls: 'tls1.0' },
          warnings: ['engine_pre_2012'],
        },
      },
    };
    const beat = await signed(env, agent, 'POST', '/v1/heartbeat', heartbeatBody(agent, '1.0.0', { survey }));
    expect(beat.status).toBe(200);
    const got = (await (await call('agent_survey', { agent_id: agent.id })).json()) as { summary: unknown; survey: unknown };
    expect(got.summary).toEqual({
      login_source: survey.login_source,
      host: 'Windows Server 2008 R2',
      databases: [
        { name: 'SMILE_FO', engine: 'SQL Server 2008 R2', login: 'smile', auth_scheme: 'SQL', tds: '7.3B', server_port: 1433, instance: 'SMILE', encryption: 'login_only', tls: 'tls1.0', warnings: ['engine_pre_2012'] },
      ],
    });
    expect(got.survey).toEqual(survey);
    expect((await call('agent_survey', { agent_id: '../x' })).isError).toBe(true);
  });
});

describe('/mcp behind Cloudflare Access (RT-0781)', () => {
  const TEAM = 'team.cloudflareaccess.com';
  const ping = (headers: Record<string, string>) =>
    Promise.resolve(
      app.request(
        'https://hub.test/mcp',
        { method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${MCP}`, ...headers }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'ping' }) },
        env,
      ),
    );

  beforeEach(() => {
    clearAccessKeyCache();
    env = testEnv({ MCP_TOKEN: MCP, MCP_ACCESS_REQUIRED: 'true', ACCESS_TEAM_DOMAIN: TEAM, MCP_ACCESS_AUD: 'mcp-aud' });
  });

  it('refuses a leaked Bearer on its own, a forged token and a token of another application', async () => {
    const signer = await accessSigner();
    vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ keys: [signer.jwk] })));
    expect((await ping({})).status).toBe(403);
    expect((await ping({ 'Cf-Access-Jwt-Assertion': 'forged.jwt.token' })).status).toBe(403);
    const other = await signer.sign({ aud: ['admin-aud'], iss: `https://${TEAM}`, exp: T0 + 300, common_name: 'x' });
    expect((await ping({ 'Cf-Access-Jwt-Assertion': other })).status).toBe(403);
  });

  it('answers a call that carries both the Bearer and a service-token JWT for the /mcp application', async () => {
    const signer = await accessSigner();
    vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ keys: [signer.jwk] })));
    const jwt = await signer.sign({ aud: ['mcp-aud'], iss: `https://${TEAM}`, exp: T0 + 300, common_name: 'hub-client-id' });
    expect((await ping({ 'Cf-Access-Jwt-Assertion': jwt })).status).toBe(200);
    // Access alone is not enough either: the Bearer is still checked.
    const res = await app.request('https://hub.test/mcp', { method: 'POST', headers: { 'Content-Type': 'application/json', 'Cf-Access-Jwt-Assertion': jwt }, body: '{}' }, env);
    expect(res.status).toBe(401);
  });

  it('fails closed when Access is required but not configured, and changes nothing when it is off', async () => {
    env = testEnv({ MCP_TOKEN: MCP, MCP_ACCESS_REQUIRED: 'true' });
    expect((await ping({})).status).toBe(403);
    env = testEnv({ MCP_TOKEN: MCP });
    expect((await ping({})).status).toBe(200);
  });
});

// RT-3590 slice 13: rtAuth / mcpTools decisions captured from the TS original stay byte-equal (CAPTURE_GOLDEN=1 rewrites it from the old TS).
// Inputs (fake tokens only; {FAKE} and {BIG} expand below, null = absent) live in golden/rtMcpPort.inputs.json.
const GOLDEN_URL = decodeURIComponent(new URL('./golden/rtMcpPort.json', import.meta.url).pathname);
const FAKE = 'fake-rt-token-000';
const { HEADERS, ENVS, USERS, PATHS, CALLS } = JSON.parse(readFileSync(GOLDEN_URL.replace('.json', '.inputs.json'), 'utf8').replaceAll('{FAKE}', FAKE).replaceAll('{BIG}', 'x'.repeat(70_000)));

async function answers(): Promise<unknown> {
  const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined), error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  try {
    const token: unknown[] = [], mcp: unknown[] = [];
    for (const env of ENVS) for (const h of HEADERS) {
      const res = (warn.mockClear(), await new Hono<{ Bindings: ReturnType<typeof testEnv> }>().use('*', requireRtToken).get('/x', (c) => c.text('next')).request('/rt/v1/x', { headers: h === null ? {} : { Authorization: h } }, testEnv(env)));
      token.push([res.status, res.headers.get('WWW-Authenticate'), await res.text(), warn.mock.calls.map((c) => String(c[0]))]);
    }
    for (const [tool, args] of CALLS) {
      const got: string[] = [], adminGet = async (p: string) => (got.push(p), new Response(tool === 'admin_get' ? '{"ok":true}' : '[]', { headers: { 'Content-Type': 'application/json' } }));
      mcp.push([got, await callTool({ env: testEnv(), fetch, adminGet } as ToolContext, tool, args).then((v) => v, (e: unknown) => String(e))]);
    }
    return { token, actor: USERS.map((u: string | null) => rtActor(u ?? undefined)), route: PATHS.map((x: string) => rtRouteTemplate(x)), mcp };
  } finally { [warn, error].forEach((s) => s.mockRestore()); }
}

describe('rt auth and mcp tools golden (RT-3590 slice 13)', () => {
  it('is byte-equal to the TS original', async () => {
    const got = JSON.stringify(await answers());
    if (process.env.CAPTURE_GOLDEN) writeFileSync(GOLDEN_URL, got); else expect(got).toBe(readFileSync(GOLDEN_URL, 'utf8'));
  }, 60_000);
});
