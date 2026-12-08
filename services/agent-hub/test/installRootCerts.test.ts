import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { legacyInstallScript } from '../src/install/legacyScript';
import { ROOT_CERTS, rootCertsBlock } from '../src/install/rootCerts';
import { installScript } from '../src/install/script';

const BASE = 'https://hub.test';
const pwsh = process.env.PWSH ?? '/Users/imac/.local/share/mise/installs/powershell-core/latest/pwsh';
const havePwsh = existsSync(pwsh) || existsSync('/usr/bin/pwsh') || existsSync('/usr/local/bin/pwsh');
const pwshBin = existsSync(pwsh) ? pwsh : 'pwsh';

const digest = (alg: 'sha256' | 'sha1', b64: string): string => createHash(alg).update(Buffer.from(b64, 'base64')).digest('hex').toUpperCase();

/** The root-certificate part of a generated installer: $RootCerts, Open-RootStore, Confirm-RootCerts. */
function grabBlock(text: string): string {
  const s = text.indexOf('$RootCerts = @(');
  const f = text.indexOf('function Confirm-RootCerts', s);
  return text.slice(s, text.indexOf('\n}\n', f) + 3);
}

describe('installer root certificates for the clouds (RT-2454)', () => {
  it('pins ISRG Root X1 and X2 by the SHA-256 and SHA-1 of the embedded DER', () => {
    expect(ROOT_CERTS.map((c) => c.name)).toEqual(['ISRG Root X1', 'ISRG Root X2']);
    for (const c of ROOT_CERTS) {
      expect(digest('sha256', c.der)).toBe(c.sha256);
      expect(digest('sha1', c.der)).toBe(c.sha1);
    }
    // Let's Encrypt's published fingerprints (letsencrypt.org/certificates).
    expect(ROOT_CERTS[0]?.sha256).toBe('96BCEC06264976F37460779ACF28C5A7CFE8A3C0AAE11A8FFCEE05C0BDDF08C6');
    expect(ROOT_CERTS[1]?.sha256).toBe('69729B8E15A86EFC177A57AFB7171DFC64ADD28C2FCA8CF1507E34453CCB1470');
  });

  it('splices the block into both installers, PowerShell 2.0 safe, and calls it after the OS checks, before the build is looked up', () => {
    const block = rootCertsBlock();
    expect(block).not.toContain('`');
    expect(block).not.toContain('${');
    expect(/^[\x09\x0a\x0d\x20-\x7e]*$/.test(block)).toBe(true);
    const text = installScript(BASE);
    expect(text).not.toContain('__ROOT_CERTS');
    expect(grabBlock(text)).toBe(grabBlock(block));
    const call = text.indexOf('    Confirm-RootCerts $v\n');
    expect(call).toBeGreaterThan(text.indexOf('    Confirm-Prereq $v '));
    expect(call).toBeLessThan(text.indexOf('$info = Get-Info $lane $os $version'));
    const legacy = legacyInstallScript(BASE, [], '');
    expect(legacy).not.toContain('__ROOT_CERTS');
    expect(grabBlock(legacy)).toBe(grabBlock(block));
    const lcall = legacy.indexOf('  Confirm-RootCerts $v\n');
    expect(lcall).toBeGreaterThan(legacy.indexOf('$v.Build -lt 7601'));
    expect(lcall).toBeLessThan(legacy.indexOf('Get-Info $target'));
    expect(legacy.indexOf('function Confirm-RootCerts')).toBeLessThan(lcall);
  });

  /** Runs Confirm-RootCerts from the generated installer against an in-memory LocalMachine\Root. */
  function run(steps: string): { log: string[]; count: number; opened: number; closed: number } {
    const script = [
      "$ErrorActionPreference = 'Stop'",
      '$global:Log = @()',
      "function Say([string]$m) { $global:Log += ('SAY ' + $m) }",
      "function Warn([string]$m) { $global:Log += ('WARN ' + $m) }",
      grabBlock(installScript(BASE)),
      '$global:Coll = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2Collection',
      '$global:Opened = 0; $global:Closed = 0; $global:FailOpen = $false',
      'function Open-RootStore {',
      '  $global:Opened++',
      "  if ($global:FailOpen) { throw 'Access is denied.' }",
      '  $s = New-Object PSObject',
      '  $s | Add-Member -MemberType NoteProperty -Name Certificates -Value $global:Coll',
      '  $s | Add-Member -MemberType ScriptMethod -Name Add -Value { param($c) [void]$global:Coll.Add($c) }',
      '  $s | Add-Member -MemberType ScriptMethod -Name Close -Value { $global:Closed++ }',
      '  return $s',
      '}',
      steps,
      "Write-Output ((@($global:Log) -join '|') + '#' + $global:Coll.Count + '#' + $global:Opened + '#' + $global:Closed)",
    ].join('\n');
    const dir = mkdtempSync(join(tmpdir(), 'dl-roots-'));
    const file = join(dir, 'run.ps1');
    writeFileSync(file, script);
    const out = execFileSync(pwshBin, ['-NoProfile', '-NonInteractive', '-File', file], { encoding: 'utf8' }).trim();
    const [log, count, opened, closed] = out.split('#');
    return { log: log ? log.split('|') : [], count: Number(count), opened: Number(opened), closed: Number(closed) };
  }

  it.skipIf(!havePwsh)('on NT 6.1 adds both roots in one line, and a second run finds them there (idempotent)', () => {
    const r = run("Confirm-RootCerts ([Version]'6.1.7600')\nConfirm-RootCerts ([Version]'6.1.7601')");
    expect(r.log).toEqual([
      'SAY Root certificates for the clouds: ISRG Root X1 added, ISRG Root X2 added.',
      'SAY Root certificates for the clouds: ISRG Root X1 already there, ISRG Root X2 already there.',
    ]);
    expect(r.count).toBe(2);
    expect(r.closed).toBe(r.opened);
  }, 60_000);

  it.skipIf(!havePwsh)('adds only the missing root when one is already trusted', () => {
    const r = run(
      '$b = [Convert]::FromBase64String($RootCerts[0].Der)\n' +
        '[void]$global:Coll.Add((New-Object System.Security.Cryptography.X509Certificates.X509Certificate2 -ArgumentList (,$b)))\n' +
        "Confirm-RootCerts ([Version]'6.1.7600')",
    );
    expect(r.log).toEqual(['SAY Root certificates for the clouds: ISRG Root X1 already there, ISRG Root X2 added.']);
    expect(r.count).toBe(2);
  }, 60_000);

  it.skipIf(!havePwsh)('leaves NT 6.2 and later alone without opening the store', () => {
    const r = run("Confirm-RootCerts ([Version]'6.2.9200')\nConfirm-RootCerts ([Version]'10.0.17763')");
    expect(r).toEqual({ log: [], count: 0, opened: 0, closed: 0 });
  }, 60_000);

  it.skipIf(!havePwsh)('refuses a certificate whose SHA-256 does not match its pin, and warns without stopping when the store cannot be opened', () => {
    const r = run(
      "$RootCerts[1].Sha256 = '00'\nConfirm-RootCerts ([Version]'6.1.7600')\n" + "$global:FailOpen = $true\nConfirm-RootCerts ([Version]'6.1.7600')",
    );
    expect(r.log).toEqual([
      'SAY Root certificates for the clouds: ISRG Root X1 added, ISRG Root X2 NOT added (SHA-256 mismatch).',
      'WARN Cannot add the root certificates for the clouds (Access is denied.); the agent tries again when it starts.',
    ]);
    expect(r.count).toBe(1);
  }, 60_000);
});
