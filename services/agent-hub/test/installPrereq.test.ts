import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { DOTNET48, prereqBlock, SP1_X64 } from '../src/install/prereq';
import { installCommand, installScript } from '../src/install/script';
import { setNow, T0, testEnv, type TestEnv } from './helpers';

const BASE = 'https://hub.test';
const pwsh = process.env.PWSH ?? '/Users/imac/.local/share/mise/installs/powershell-core/latest/pwsh';
const havePwsh = existsSync(pwsh) || existsSync('/usr/bin/pwsh') || existsSync('/usr/local/bin/pwsh');
const pwshBin = existsSync(pwsh) ? pwsh : 'pwsh';
let env: TestEnv;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('installer prerequisites (RT-2454)', () => {
  it('asks for TLS 1.2 inside try/catch, in the script and in the pasted one-liner (PowerShell 2.0 on .NET 3.5 refuses 3072)', () => {
    const text = installScript(BASE);
    expect(text).toContain('try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 }');
    expect(text).toContain('catch { Write-Verbose (' + "'This PowerShell cannot ask for TLS 1.2");
    expect(installCommand(BASE, 'ABCD-1234')).toMatch(/^try \{ \[Net\.ServicePointManager\]::SecurityProtocol = \[Net\.ServicePointManager\]::SecurityProtocol -bor 3072 \} catch \{ \}; &/);
    // No bare assignment is left outside a try.
    for (const line of text.split('\n').filter((l) => l.includes('SecurityProtocol =') && !l.trimStart().startsWith('#'))) expect(line.trimStart().startsWith('try {')).toBe(true);
  });

  it('checks NT 6.1 build < 7601 (no SP1) before any download: installs SP1, or goes on without it (RT-2454 7600 bypass)', async () => {
    const { legacyInstallScript } = await import('../src/install/legacyScript');
    const text = installScript(BASE);
    const gate = text.indexOf('Confirm-ServicePack $v');
    expect(gate).toBeGreaterThan(0);
    expect(text).toContain('$osVersion.Build -lt 7601');
    expect(text).toContain('$osVersion.Major -eq 6 -and $osVersion.Minor -eq 1');
    expect(text).toContain('[switch]$SkipSP1');
    expect(text).toContain("$env:DL_AGENT_SKIP_SP1 -eq '1'");
    expect(text).toContain('function Skip-ServicePack');
    expect(text).toContain('KB976932');
    expect(text).toContain('Confirm-ServicePack $v');
    expect(text.indexOf('Confirm-ServicePack $v')).toBeLessThan(text.indexOf('Confirm-Prereq $v'));
    expect(gate).toBeLessThan(text.indexOf('Get-Info $lane'));
    const legacy = legacyInstallScript(BASE, [], '');
    const lg = legacy.indexOf('$v.Build -lt 7601');
    expect(lg).toBeGreaterThan(0);
    const skip = legacy.indexOf('No Service Pack 1: skipping SP1 and .NET Framework 4.8');
    expect(skip).toBeGreaterThan(lg);
    expect(skip).toBeLessThan(legacy.indexOf('Get-Info $target'));
    // Only the 32-bit box still stops (its build needs SP1).
    expect(legacy.slice(lg, skip)).toContain("$env:PROCESSOR_ARCHITEW6432 -eq 'AMD64'");
    expect(legacy.slice(lg, skip)).toContain('exit 79');
  });

  it('leaves no bare TLS 1.2 assignment in any generated script or the verify copy', async () => {
    const { legacyInstallScript } = await import('../src/install/legacyScript');
    const { bootCommand } = await import('../src/install/deployPage');
    const { readFileSync } = await import('node:fs');
    const verify = readFileSync(join(__dirname, '../../../scripts/release/client-copy/verify.ps1'), 'utf8');
    const einv = readFileSync(join(__dirname, '../src/install/einvoice.ts'), 'utf8');
    for (const text of [legacyInstallScript(BASE, [], ''), bootCommand('https://x/y'), verify, einv]) {
      for (const line of text.split('\n').filter((l) => l.includes('-bor 3072') && !l.trimStart().startsWith('#') && !l.trimStart().startsWith('*'))) expect(line).toMatch(/try \{.*-bor 3072.*\} catch|try \{ \[Net/);
    }
  });

  it('detects .NET 4.5+ by the registry Release value (378389) and offers 4.8 with a pinned SHA-256 and a -NoPrereq switch', () => {
    const text = installScript(BASE);
    expect(text).toContain('HKLM:\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full');
    expect(text).toContain('$DotNetMinRelease = 378389');
    expect(text).toContain('[switch]$NoPrereq');
    expect(text).toContain("$env:DL_AGENT_NO_PREREQ -eq '1'");
    expect(text).toContain(DOTNET48.sha256);
    expect(text).toContain('Size = ' + DOTNET48.size);
    expect(text).toContain(DOTNET48.url);
    expect(text).toContain("'" + DOTNET48.hubPath + "'");
    expect(text).not.toContain('__DOTNET');
    expect(text).not.toContain('__PREREQ_BLOCK__');
    expect(text).toContain("'/q', '/norestart'");
    for (const key of ['SCHANNEL\\Protocols\\TLS 1.2', "'Enabled' 1", "'DisabledByDefault' 0", "'SchUseStrongCrypto' 1", "'SystemDefaultTlsVersions' 1", 'v2.0.50727', 'v4.0.30319', 'Wow6432Node']) expect(text).toContain(key);
    expect(text).toContain('Get-AuthenticodeSignature');
    expect(text).toContain('O=Microsoft Corporation');
  });

  it('runs the prerequisites after the OS check and before the build is looked up, and a restart exits 3010 without "FAILED"', () => {
    const text = installScript(BASE);
    const at = text.indexOf('    Confirm-Prereq $v ');
    expect(at).toBeGreaterThan(text.indexOf("$os = $os + '-' + $arch"));
    expect(at).toBeLessThan(text.indexOf('$info = Get-Info $lane $os $version'));
    expect(text).toContain('Khoi dong lai may roi chay lai dung lenh nay');
    expect(text).toContain('Stop-Install 3010 $restart ');
    expect(text).toContain("if ($rc -eq 3010) { Write-Host ('[dl-agent] ' + $_.Exception.Message) -ForegroundColor Yellow }");
  });

  it('serves the same .NET installer from the hub (streamed, never cached) and says 502 when Microsoft fails', async () => {
    const body = new Uint8Array([1, 2, 3, 4]);
    const f = vi.fn(async () => new Response(body, { status: 200, headers: { 'Content-Length': '4' } }));
    vi.stubGlobal('fetch', f);
    const res = await app.request(BASE + DOTNET48.hubPath, {}, env);
    expect(res.status).toBe(200);
    expect(f).toHaveBeenCalledWith(DOTNET48.url);
    expect(res.headers.get('Cache-Control')).toContain('no-store');
    expect(new Uint8Array(await res.arrayBuffer())).toEqual(body);
    vi.stubGlobal('fetch', vi.fn(async () => new Response('x', { status: 503 })));
    expect((await app.request(BASE + DOTNET48.hubPath, {}, env)).status).toBe(502);
  });

  it('pins Service Pack 1 (URL, size, SHA-256) and serves it from the hub', async () => {
    const text = installScript(BASE);
    expect(text).toContain(SP1_X64.url);
    expect(text).toContain(SP1_X64.sha256);
    expect(text).toContain('Size = ' + SP1_X64.size);
    expect(text).toContain("'" + SP1_X64.hubPath + "'");
    expect(text).toContain("'/quiet', '/nodialog', '/norestart'");
    expect(text).not.toContain('__SP1');
    expect(SP1_X64.url.startsWith('http://')).toBe(true);
    const f = vi.fn(async () => new Response(new Uint8Array([1, 2]), { status: 200, headers: { 'Content-Length': '2' } }));
    vi.stubGlobal('fetch', f);
    const res = await app.request(BASE + SP1_X64.hubPath, {}, env);
    expect(res.status).toBe(200);
    expect(f).toHaveBeenCalledWith(SP1_X64.url);
    vi.stubGlobal('fetch', vi.fn(async () => new Response('x', { status: 503 })));
    expect((await app.request(BASE + SP1_X64.hubPath, {}, env)).status).toBe(502);
  });

  /** Runs Confirm-ServicePack with disk, download and installer mocked; prints "ok" or "code=N". */
  function runSp1(opts: { build: number; setupExit?: number; freeBytes?: number; noPrereq?: boolean; skipSp1?: boolean; envSkip?: boolean; arch?: string; downloadFails?: boolean }): string {
    const text = installScript(BASE);
    const grab = (name: string): string => {
      const s = text.indexOf('function ' + name);
      return text.slice(s, text.indexOf('\n}\n', s) + 3);
    };
    const dir = mkdtempSync(join(tmpdir(), 'dl-sp1-'));
    const script = [
      "$Hub = '" + BASE + "'; $Product = 'dl-agent'; $NoPrereq = " + (opts.noPrereq ? '$true' : '$false') + '; $SkipSP1 = ' + (opts.skipSp1 ? '$true' : '$false'),
      "$env:DL_AGENT_SKIP_SP1 = '" + (opts.envSkip ? '1' : '') + "'; $env:DL_AGENT_NO_PREREQ = ''",
      "$env:ProgramData = '" + dir + "'; $env:SystemDrive = 'C:'; $env:PROCESSOR_ARCHITECTURE = '" + (opts.arch ?? 'AMD64') + "'; $env:PROCESSOR_ARCHITEW6432 = ''",
      text.slice(text.indexOf('$Sp1Pkg = '), text.indexOf('\n', text.indexOf('$Sp1Pkg = '))),
      '$global:Log = @()',
      'function Say([string]$m) { $global:Log += $m }',
      'function Warn([string]$m) { $global:Log += ("WARN " + $m) }',
      grab('Stop-Install'),
      grab('Skip-ServicePack'),
      grab('Confirm-ServicePack'),
      'function Get-WmiObject { param($Class, $Filter) $global:Log += "disk"; return (New-Object PSObject -Property @{ FreeSpace = ' + (opts.freeBytes ?? 20 * 1024 ** 3) + ' }) }',
      'function Get-Sp1Installer([string]$dest) { $global:Log += "download"; ' + (opts.downloadFails ? 'throw "download failed"' : '') + ' }',
      'function Start-Process { param($FilePath, $ArgumentList, [switch]$Wait, [switch]$PassThru) $global:Log += ("setup " + ($ArgumentList -join " ")); return (New-Object PSObject -Property @{ ExitCode = ' + (opts.setupExit ?? 0) + ' }) }',
      'try { Confirm-ServicePack (New-Object Version "6.1.' + opts.build + '.0"); $r = "ok" } catch { $r = "code=" + $_.Exception.Data["code"] }',
      '$r + " | " + ($global:Log -join " ; ") + " | dirLeft=" + (Test-Path "' + dir + '/dl-agent-prereq") + " | skipped=" + [bool]$script:Sp1Skipped',
    ].join('\n');
    return execFileSync(pwshBin, ['-NoProfile', '-Command', script], { encoding: 'utf8' }).trim();
  }

  it.skipIf(!havePwsh)('SP1: build 7601 skips everything', () => {
    expect(runSp1({ build: 7601 })).toMatch(/^ok \|  \|/);
  });

  it.skipIf(!havePwsh)('SP1: build 7600 downloads, installs quietly, removes the file and exits 3010 (0, 3010 and 1641 all count)', () => {
    for (const setupExit of [0, 3010, 1641]) {
      const out = runSp1({ build: 7600, setupExit });
      expect(out).toContain('code=3010');
      expect(out).toContain('download ; setup /quiet /nodialog /norestart');
      expect(out).toContain('dirLeft=False');
    }
  });

  it.skipIf(!havePwsh)('SP1 (7600 bypass): goes on without SP1 and .NET 4.8, one line why, when the installer or download fails, -SkipSP1/-NoPrereq is set or the disk is short; a 32-bit PC still stops with 79', () => {
    const oneSkipLine = (out: string, why: string): void => {
      expect(out).toMatch(/^ok \|/);
      expect(out).toContain('skipped=True');
      expect(out.match(/WARN [^;|]*skipping SP1 and \.NET Framework 4\.8/g)?.length).toBe(1);
      expect(out).toContain(why);
    };
    const failed = runSp1({ build: 7600, setupExit: 1603 });
    oneSkipLine(failed, 'exit 1603');
    expect(failed).toContain('dirLeft=False');
    const dl = runSp1({ build: 7600, downloadFails: true });
    oneSkipLine(dl, 'download failed');
    expect(dl).not.toContain('setup /quiet');
    expect(dl).toContain('dirLeft=False');
    for (const o of [{ skipSp1: true }, { envSkip: true }]) {
      const s = runSp1({ build: 7600, ...o });
      oneSkipLine(s, '-SkipSP1');
      expect(s).not.toContain('download');
      expect(s).not.toContain('disk');
    }
    const no = runSp1({ build: 7600, noPrereq: true });
    oneSkipLine(no, '-NoPrereq');
    expect(no).not.toContain('download');
    const low = runSp1({ build: 7600, freeBytes: 1024 ** 3 });
    oneSkipLine(low, 'not enough free space');
    expect(low).not.toContain('download');
    // 7601+ is untouched by -SkipSP1.
    expect(runSp1({ build: 7601, skipSp1: true })).toMatch(/^ok \|  \|.*skipped=False/);
    const x86 = runSp1({ build: 7600, arch: 'x86' });
    expect(x86).toContain('code=79');
    expect(x86).not.toContain('download');
  });

  it.skipIf(!havePwsh)('the whole script parses under PowerShell', () => {
    const dir = mkdtempSync(join(tmpdir(), 'dl-prereq-parse-'));
    const file = join(dir, 'install.ps1');
    execFileSync('bash', ['-c', 'cat > "$0"', file], { input: installScript(BASE) });
    const out = execFileSync(pwshBin, ['-NoProfile', '-Command', '$e = $null; $t = $null; [void][Management.Automation.Language.Parser]::ParseFile($env:DL_PARSE_FILE, [ref]$t, [ref]$e); $e.Count; $e | ForEach-Object { $_.Message }'], { encoding: 'utf8', env: { ...process.env, DL_PARSE_FILE: file } }).trim();
    expect(out).toBe('0');
  });

  /** Runs Confirm-Prereq with the registry, download and installer mocked; prints "ok" or "code=N". */
  function run(opts: { os: string; sp: string; releases: number[]; setupExit?: number; releaseAfterSetup?: number; noPrereq?: boolean; downloaded?: boolean; sp1Skipped?: boolean }): string {
    const text = installScript(BASE);
    const grab = (name: string): string => {
      const s = text.indexOf('function ' + name);
      return text.slice(s, text.indexOf('\n}\n', s) + 3);
    };
    const dir = mkdtempSync(join(tmpdir(), 'dl-prereq-'));
    const script = [
      "$Hub = '" + BASE + "'; $Product = 'dl-agent'; $DotNetMinRelease = 378389; $NoPrereq = " + (opts.noPrereq ? '$true' : '$false'),
      "$env:ProgramData = '" + dir + "'",
      '$global:Log = @(); $global:Rel = ' + opts.releases[0] + '; $script:Sp1Skipped = ' + (opts.sp1Skipped ? '$true' : '$false'),
      'function Say([string]$m) { $global:Log += $m }',
      'function Warn([string]$m) { $global:Log += ("WARN " + $m) }',
      grab('Stop-Install'),
      grab('Confirm-Prereq'),
      'function Get-DotNetRelease { return $global:Rel }',
      'function Enable-Tls12 { $global:Log += "tls"; return $true }',
      'function Get-DotNetInstaller([string]$dest) { $global:Log += "download" }',
      'function Start-Process { param($FilePath, $ArgumentList, [switch]$Wait, [switch]$PassThru) $global:Log += ("setup " + ($ArgumentList -join " ")); $global:Rel = ' + (opts.releaseAfterSetup ?? 0) + '; return (New-Object PSObject -Property @{ ExitCode = ' + (opts.setupExit ?? 0) + ' }) }',
      'try { Confirm-Prereq (New-Object Version "' + opts.os + '") "' + opts.sp + '"; $r = "ok" } catch { $r = "code=" + $_.Exception.Data["code"] }',
      '$r + " | " + ($global:Log -join " ; ")',
    ].join('\n');
    return execFileSync(pwshBin, ['-NoProfile', '-Command', script], { encoding: 'utf8' }).trim();
  }

  it.skipIf(!havePwsh)('2008 R2 without .NET 4.5: installs 4.8, then asks for a restart (3010) when the Release key is not there yet', () => {
    const out = run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], setupExit: 0, releaseAfterSetup: 0 });
    expect(out).toContain('code=3010 | ');
    expect(out).toContain('tls ; ');
    expect(out).toContain('download ; setup /q /norestart');
    expect(run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], setupExit: 3010 })).toContain('code=3010');
    expect(run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], setupExit: 1641 })).toContain('code=3010');
  });

  it.skipIf(!havePwsh)('2008 R2 without .NET 4.5: the installer runs through when it registers 4.8 at once', () => {
    const out = run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], setupExit: 0, releaseAfterSetup: 528040 });
    expect(out.startsWith('ok | ')).toBe(true);
    expect(out).toContain('.NET Framework 4.8 is installed.');
  });

  it.skipIf(!havePwsh)('running the same line again after the restart is idempotent: .NET present, nothing downloaded or run, the install goes on', () => {
    const out = run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [528040] });
    expect(out.startsWith('ok | ')).toBe(true);
    expect(out).not.toContain('download');
    expect(out).not.toContain('setup');
    expect(out).toContain('release 528040');
  });

  it.skipIf(!havePwsh)('7600 with SP1 skipped (RT-2454 7600 bypass): no TLS switch, no .NET download or install, no stop', () => {
    expect(run({ os: '6.1.7600.0', sp: '', releases: [0], sp1Skipped: true })).toBe('ok |');
  });

  it.skipIf(!havePwsh)('stops with a clear next step without SP1 or when the .NET installer fails, and -NoPrereq skips it all', () => {
    expect(run({ os: '6.1.7600.0', sp: '', releases: [0] })).toMatch(/^code=78 \| tls ;/);
    const failed = run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], setupExit: 1603 });
    expect(failed).toContain('code=70');
    expect(run({ os: '6.1.7601.0', sp: 'Service Pack 1', releases: [0], noPrereq: true })).toMatch(/^ok \| .*skipped/);
    // Windows 8 and newer ship .NET 4.5+: only a warning, never an install.
    const w10 = run({ os: '10.0.19045.0', sp: '', releases: [0] });
    expect(w10).not.toContain('download');
    expect(w10).toMatch(/^ok \|/);
  });
});

describe('script-scope variables under StrictMode (RT-2950)', () => {
  it('assigns every $script: variable before its first read', () => {
    const s = prereqBlock();
    const names = new Set([...s.matchAll(/\$script:(\w+)/g)].map((m) => m[1]));
    expect(names.has('Sp1Skipped')).toBe(true);
    for (const n of names) {
      const first = s.search(new RegExp('\\$script:' + n + '\\s*=(?!=)'));
      const firstRead = s.search(new RegExp('\\$script:' + n + '(?!\\w)(?!\\s*=(?!=))'));
      expect(first, n).toBeGreaterThanOrEqual(0);
      expect(first, n).toBeLessThan(firstRead < 0 ? Infinity : firstRead);
    }
  });
});
