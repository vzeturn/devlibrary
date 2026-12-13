import { execFile, execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { afterEach, describe, expect, it } from 'vitest';
import { app } from '../src/index';
import { testEnv } from './helpers';

/** The reporter of the served install.ps1 (RT-3072), run for real in pwsh against a local hub. */
const pwsh = ((): boolean => {
  try {
    execFileSync('pwsh', ['-NoProfile', '-Command', '1'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
})();

const script = async (): Promise<string> => (await app.request('https://hub.test/install.ps1', {}, testEnv())).text();

async function reporter(): Promise<string> {
  const text = await script();
  const from = text.indexOf('# -- install report (RT-3072)');
  const to = text.indexOf('# -- end install report');
  expect(from).toBeGreaterThan(0);
  expect(to).toBeGreaterThan(from);
  return text.slice(from, to);
}

let dir = '';
let server: Server | undefined;
afterEach(() => {
  server?.close();
  server = undefined;
  if (dir) rmSync(dir, { recursive: true, force: true });
  dir = '';
});

async function run(hub: string, extra = ''): Promise<string> {
  dir = mkdtempSync(join(tmpdir(), 'dl-report-'));
  const probe = join(dir, 'probe.ps1');
  writeFileSync(
    probe,
    [
      'Set-StrictMode -Version 2.0',
      "$ErrorActionPreference = 'Stop'",
      `$Hub = '${hub}'`,
      "$Code = 'ABCD-EFGH-JKLM'",
      "$Target = 'windows-x86_64'",
      `$DlState = @{ Step = 'download'; Data = '${dir}'; Log = @('[dl-agent] "quoted" C:\\Users\\nam\\x', 'Authorization: Bearer abc.def.ghijk'); Old = '1.4.0'; New = '1.5.0'; Lane = 'stable'; Os = 'Windows Server 2008 R2' }`,
      await reporter(),
      extra,
      "Send-InstallReport 'failure' 69 'Lỗi tải: -Code ABCD-EFGH-JKLM Password=hunter2;'",
      "'done'",
    ].join('\n'),
  );
  const { stdout } = await promisify(execFile)('pwsh', ['-NoProfile', '-File', probe], { timeout: 30_000 });
  return stdout.trim();
}

/** A hub that keeps the bodies it is sent. */
async function listen(bodies: string[]): Promise<string> {
  server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (c: Buffer) => chunks.push(c));
    req.on('end', () => {
      bodies.push(Buffer.concat(chunks).toString('utf8'));
      res.writeHead(202).end();
    });
  });
  await new Promise<void>((ok) => server?.listen(0, '127.0.0.1', ok));
  return `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
}

describe('install.ps1 reporter', () => {
  it('uses nothing PowerShell 2.0 lacks to build the report', async () => {
    const text = await reporter();
    for (const cmd of ['New-Guid', 'ConvertTo-Json', 'ConvertFrom-Json', 'Invoke-RestMethod', 'Invoke-WebRequest', 'Get-FileHash', '::new(', '[pscustomobject]']) {
      expect(text).not.toContain(cmd);
    }
  });

  it.skipIf(!pwsh)('sends one valid JSON report with no secret in it and keeps the install id', async () => {
    const bodies: string[] = [];
    expect(await run(await listen(bodies))).toBe('done');
    expect(bodies).toHaveLength(1);
    const sent = JSON.parse(bodies[0] ?? '') as Record<string, unknown>;
    expect(sent).toMatchObject({ outcome: 'failure', step: 'download', exit_code: 69, old_version: '1.4.0', new_version: '1.5.0' });
    expect(sent.install_id).toBe(readFileSync(join(dir, 'install-id'), 'utf8'));
    expect(sent.code_hash).toMatch(/^[0-9a-f]{64}$/);
    expect(sent.error).toContain('Lỗi tải');
    for (const secret of ['ABCD-EFGH-JKLM', 'hunter2', 'abc.def', 'Users\\\\nam']) expect(bodies[0]).not.toContain(secret);
  }, 40_000);

  it.skipIf(!pwsh)('never gets in the way when the hub is unreachable', async () => {
    expect(await run('http://127.0.0.1:1')).toBe('done');
  }, 40_000);

  it.skipIf(!pwsh)('sends nothing when opted out', async () => {
    const bodies: string[] = [];
    expect(await run(await listen(bodies), "$env:DL_AGENT_NO_REPORT = '1'")).toBe('done');
    expect(bodies).toHaveLength(0);
  }, 40_000);
});
