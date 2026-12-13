import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { sha256Hex } from '../src/lib/crypto';
import { normaliseCode } from '../src/services/enroll';
import { redact, normalizeError, fingerprintOf } from '../src/domain/installReport';
import { admin, createCode, createTenant, setNow, T0, testEnv, type TestEnv } from './helpers';

const MCP = 'test-mcp-token';
let env: TestEnv;

const body = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  install_id: 'b1f0c2d4-1111-2222-3333-444455556666',
  outcome: 'failure',
  step: 'download',
  exit_code: 1,
  error: 'Download failed: The remote name could not be resolved',
  old_version: '1.4.0',
  new_version: '1.5.0',
  channel: 'stable',
  target: 'windows-x86_64',
  os: 'windows-x86_64',
  ps_version: '5.1.19041.1',
  log: ['[dl-agent] Checking', '[dl-agent] Downloading'],
  ...over,
});

const post = (b: unknown, ip = '203.0.113.7'): Promise<Response> =>
  Promise.resolve(
    app.request(
      'https://hub.test/install/report',
      { method: 'POST', headers: { 'Content-Type': 'application/json', 'CF-Connecting-IP': ip }, body: typeof b === 'string' ? b : JSON.stringify(b) },
      env,
    ),
  );

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv({ MCP_TOKEN: MCP });
});
afterEach(() => vi.useRealTimers());

describe('redact', () => {
  it('removes codes, keys, tokens, passwords, connection strings and user names', () => {
    const out = redact(
      'run -Code ABCD-EFGH-JKLM -SqlPassword hunter2 Server=db1;Password=p@ss;User ID=sa C:\\Users\\alice\\AppData Bearer abcdefgh12345678 token=zzz mail bob@x.com',
    );
    for (const leak of ['ABCD-EFGH', 'hunter2', 'p@ss', 'alice', 'abcdefgh12345678', 'zzz', 'bob@x.com', 'db1']) expect(out).not.toContain(leak);
  });
  it('normalizes volatile parts so one fault has one fingerprint', async () => {
    expect(normalizeError('failed after 1234 ms at C:\\Users\\a\\x')).toBe(normalizeError('failed after 99 ms at C:\\Users\\b\\x'));
    expect((await fingerprintOf('download', 'timeout 5')).fingerprint).toBe((await fingerprintOf('download', 'timeout 77')).fingerprint);
  });
});

describe('POST /install/report', () => {
  it('accepts a failure, stores it redacted and dedupes by fingerprint', async () => {
    const r1 = await post(body({ error: 'x -Code ABCD-EFGH-JKLM broke', log: ['password=secret123 line'] }));
    expect(r1.status).toBe(202);
    const j1 = (await r1.json()) as { fingerprint: string; new: boolean };
    expect(j1.new).toBe(true);
    expect(j1.fingerprint).toMatch(/^[0-9a-f]{16}$/);
    const raw = JSON.stringify(env.DB.raw.prepare('SELECT * FROM install_reports').all());
    expect(raw).not.toContain('ABCD-EFGH');
    expect(raw).not.toContain('secret123');

    const j2 = (await (await post(body({ error: 'x -Code WXYZ-WXYZ-WXYZ broke' }))).json()) as { fingerprint: string; new: boolean };
    expect(j2.fingerprint).toBe(j1.fingerprint);
    expect(j2.new).toBe(false);
    const rows = env.DB.raw.prepare('SELECT count FROM install_failures').all() as { count: number }[];
    expect(rows).toEqual([{ count: 2 }]);
  });

  it('stores a success without a fingerprint and without a failure row', async () => {
    const res = await post(body({ outcome: 'success', step: 'install', exit_code: 0, error: '' }));
    expect(res.status).toBe(202);
    expect(env.DB.raw.prepare('SELECT * FROM install_failures').all()).toHaveLength(0);
  });

  it('rejects bad shapes, unknown fields, bad json and oversized bodies', async () => {
    expect((await post(body({ outcome: 'weird' }))).status).toBe(400);
    expect((await post(body({ extra: 1 }))).status).toBe(400);
    expect((await post('{nope')).status).toBe(400);
    expect((await post(body({ log: Array.from({ length: 61 }, () => 'l') }))).status).toBe(400);
    expect((await post(body({ error: 'e'.repeat(30000) }))).status).toBeGreaterThanOrEqual(400);
    const big = await post(' '.repeat(30000));
    expect(big.status).toBe(413);
  });

  it('limits one address to 20 reports per window, others unaffected', async () => {
    for (let i = 0; i < 20; i++) expect((await post(body(), '198.51.100.1')).status).toBe(202);
    expect((await post(body(), '198.51.100.1')).status).toBe(429);
    expect((await post(body(), '198.51.100.2')).status).toBe(202);
    setNow(T0 + 700);
    expect((await post(body(), '198.51.100.1')).status).toBe(202);
  });

  it('names the customer from the code hash and never from a claim', async () => {
    await createTenant(env, 'acme', false);
    const code = await createCode(env, 'acme');
    const hash = await sha256Hex(normaliseCode(code));
    await post(body({ code_hash: hash }));
    await post(body({ code_hash: 'f'.repeat(64), error: 'other' }));
    const rows = env.DB.raw.prepare('SELECT tenant_id FROM install_reports ORDER BY received_at, rowid').all();
    expect(rows).toEqual([{ tenant_id: 'acme' }, { tenant_id: null }]);
  });
});

describe('reading reports', () => {
  beforeEach(async () => {
    await createTenant(env, 'acme', false);
    const hash = await sha256Hex(normaliseCode(await createCode(env, 'acme')));
    await post(body({ code_hash: hash }));
    setNow(T0 + 100);
    await post(body({ outcome: 'success', step: 'install', exit_code: 0, error: '', code_hash: hash }));
    await post(body({ error: 'unrelated' }), '198.51.100.9');
  });

  it('filters admin list by customer, since and outcome', async () => {
    const get = async (q: string): Promise<{ outcome: string }[]> =>
      ((await (await admin(env, 'GET', '/admin/install-reports' + q)).json()) as { install_reports: { outcome: string }[] }).install_reports;
    expect(await get('')).toHaveLength(3);
    expect(await get('?tenant_id=acme')).toHaveLength(2);
    expect(await get('?outcome=failure')).toHaveLength(2);
    expect(await get('?tenant_id=acme&outcome=success')).toHaveLength(1);
    expect(await get('?since=' + (T0 + 50))).toHaveLength(2);
    const f = (await (await admin(env, 'GET', '/admin/install-failures')).json()) as { install_failures: { count: number }[] };
    expect(f.install_failures.map((x) => x.count).sort()).toEqual([1, 1]);
  });

  it('is reachable from the MCP console', async () => {
    const res = await app.request(
      'https://hub.test/mcp',
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + MCP },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_install_reports', arguments: { customer: 'acme', outcome: 'failure' } } }),
      },
      env,
    );
    const out = (await res.json()) as { result: { content: { text: string }[]; isError?: boolean } };
    expect(out.result.isError).toBeFalsy();
    const j = JSON.parse(out.result.content[0]!.text) as { status: number; body: { install_reports: unknown[] } };
    expect(j.status).toBe(200);
    expect(j.body.install_reports).toHaveLength(1);
  });
});
