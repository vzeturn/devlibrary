import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from '../src/index';
import { ARRIVAL_LEGACY_SQL_BODY } from '../src/install/arrival';
import { installScript } from '../src/install/script';
import { admin, createTenant, manifestText, setNow, T0, testEnv, type TestEnv } from './helpers';

const BASE = 'https://hub.test';
let env: TestEnv;

const get = async (path: string): Promise<Response> => app.request(`${BASE}${path}`, {}, env);

/** A canary manifest whose windows-x86_64 build is stored on this hub. */
function hubManifest(version: string): string {
  return manifestText(version, 'canary', T0).replace('https://dl.test/a.exe', `${BASE}/v1/artifacts/dl-agent/${version}/windows-x86_64/dl-agent.exe`);
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  setNow(T0);
  env = testEnv();
});
afterEach(() => vi.useRealTimers());

describe('install script', () => {
  it('reports every run to the hub, safely (RT-3072)', async () => {
    const text = await (await get('/install.ps1')).text();
    expect(text).toContain('function Send-InstallReport');
    expect(text).toContain("'/install/report'");
    expect(text).toContain('.Timeout = 5000');
    expect(text).toContain('DL_AGENT_NO_REPORT');
    expect(text).toContain('Send-InstallReport \'success\'');
    expect(text).toContain('Send-InstallReport \'failure\'');
    for (const step of ['args', 'admin', 'prereq', 'info', 'download', 'verify-self', 'install']) expect(text).toContain("$DlState.Step = '" + step + "'");
    expect(text).not.toContain('ConvertTo-Json');
    expect(text).not.toContain('Invoke-RestMethod');
    expect(text).not.toContain('Get-FileHash');
    expect(text).not.toContain('`');
    expect(text).not.toContain('${');
    expect(text).not.toContain('Get-Content');
  });

  it('serves the installer with this hub as default, never cached', async () => {
    const res = await get('/install.ps1');
    expect(res.status).toBe(200);
    expect(res.headers.get('Cache-Control')).toContain('no-store');
    const text = await res.text();
    expect(text).toContain(`[string]$Hub = '${BASE}'`);
    expect(text).not.toContain('__HUB__');
  });

  it('takes the short form with no options and the long forms with them', async () => {
    const text = await (await get('/install.ps1')).text();
    expect(text).toContain(`irm ${BASE}/install.ps1 | iex`);
    expect(text).toContain(`& ([scriptblock]::Create((irm ${BASE}/install.ps1))) -Code XXXX-XXXX -Channel canary`);
    expect(text).toContain(`DownloadString('${BASE}/install.ps1'))) -Code 'XXXX-XXXX'`);
    const params = text.slice(text.indexOf('param('), text.indexOf('$DlState'));
    // The target is the only positional option; everything else is named, unattended through env.
    expect(params.indexOf('[string]$Target = ')).toBe(params.indexOf('[string]$') );
    for (const p of [
      '[string]$Code = $env:DL_AGENT_ENROLL_CODE',
      '[string]$Channel = $env:DL_AGENT_CHANNEL',
      '[string]$SqlAuth = $env:DL_AGENT_SQL_AUTH',
      '[string]$SqlServer = $env:DL_AGENT_SQL_SERVER',
      '[string]$SqlUser = $env:DL_AGENT_SQL_USER',
      "[string]$Setup = ''",
      '[string[]]$Replace = @()',
    ]) {
      expect(params).toContain(p);
    }
    // Validated by hand (ValidateSet would reject an empty env default) and unknown arguments refused.
    expect(text).toContain("$Target -notmatch '^(|stable|latest|canary|auto|\\d+\\.\\d+\\.\\d+([-+][0-9A-Za-z.-]+)?)$'");
    expect(text).toContain("$Channel -notmatch '^(|stable|canary)$'");
    expect(text).toContain("$SqlAuth -notmatch '^(|windows|sql)$'");
    expect(text).toContain('if ($DlState.Extra.Count -gt 0) { Stop-Install 78');
  });

  it('runs on PowerShell 2.0 and fits a raw template: no backtick, no dollar-brace, ASCII only', async () => {
    for (const path of ['/install.ps1', '/install/legacy.ps1', '/uninstall.ps1']) {
      const text = await (await get(path)).text();
      expect(text, path).not.toContain('`');
      expect(text, path).not.toContain('${');
      // The previous installer keeps its text as it was (a few non-ASCII signs in comments).
      if (path !== '/install/legacy.ps1') expect(/^[\x09\x0a\x0d\x20-\x7e]*$/.test(text), path).toBe(true);
      for (const ps3 of ['Invoke-RestMethod', 'Invoke-WebRequest', 'ConvertFrom-Json', 'ConvertTo-Json', 'Get-FileHash', '::new(', '$PSScriptRoot', '[ordered]', '[pscustomobject]', ' -in ', ' -notin ']) {
        expect(text, `${path} ${ps3}`).not.toContain(ps3);
      }
    }
  });

  it('never takes, sets or prints a password: the binary asks for it hidden or reads env', async () => {
    const text = await (await get('/install.ps1')).text();
    const params = text.slice(text.indexOf('param('), text.indexOf('$DlState'));
    expect(params).not.toMatch(/password|secret/i);
    expect(text).not.toMatch(/-SqlPassword|--password|--sql-password|Read-Host/);
    expect(text).not.toMatch(/\$env:DL_AGENT_SQL_PASSWORD\s*=/);
    for (const line of text.split('\n')) {
      if (/Say|Warn|Write-Host/.test(line)) expect(line).not.toMatch(/\$legacy|\$Code\b|\$SqlConnection|assword/);
    }
    // The secrets this script hands over travel in env and are removed when it ends.
    expect(text).toContain('$env:DL_AGENT_ENROLL_CODE = $Code');
    expect(text).toContain('$env:DL_AGENT_SQL_CONNECTION = $SqlConnection');
    expect(text).toContain('$env:DL_AGENT_SQL_LEGACY = $legacy');
    const argv = text.slice(text.indexOf("$argv = @('install')"), text.indexOf('if ($Code) { $env:'));
    expect(argv).not.toMatch(/\$Code\b|\$SqlConnection|\$legacy\b/);
    const fin = text.slice(text.indexOf('  } finally {', text.indexOf('function Install-Agent')));
    expect(fin).toContain("foreach ($n in ($HandoffSecrets + $SetupSecrets)) { Remove-Item ('Env:' + $n)");
    for (const name of ['DL_AGENT_ENROLL_CODE', 'DL_AGENT_SQL_CONNECTION', 'DL_AGENT_SQL_LEGACY', 'DL_AGENT_SETUP_ARGS', 'DL_AGENT_SQL_PASSWORD', 'DL_AGENT_ARRIVAL_TOKEN']) {
      expect(text).toContain(`'${name}'`);
    }
  });

  it('rejects an HTML page or other garbage as an unreachable hub or a proxy', async () => {
    const text = await (await get('/install.ps1')).text();
    expect(text).toContain("$Unreachable = 'hub unreachable or blocked by a proxy'");
    const info = text.slice(text.indexOf('function Get-Info'), text.indexOf('function Show-AvBlock'));
    expect(info).toContain("$info['sha256'] -notmatch '^[0-9a-fA-F]{64}$'");
    expect(info).toContain('Stop-Install 69 ($Unreachable');
    expect(text).toContain("if ($manifest -notmatch '^\\s*\\{') { Stop-Install 69 ($Unreachable");
    // Every failure names the next step.
    for (const line of text.split('\n').filter((l) => l.includes('Stop-Install ') && !l.includes('function Stop-Install'))) {
      expect(line).toMatch(/Stop-Install \$?\w+ .+ '.+'\s*\}?\s*$|Stop-Install \$?\w+ .+\) \(.+\)\s*\}?\s*$/);
    }
    expect(text).toContain("Write-Host ('[dl-agent] Next: ' + $next) -ForegroundColor Yellow");
  });

  it('checks size, SHA-256 and the release signature before the build runs, then removes the download', async () => {
    const text = await (await get('/install.ps1')).text();
    const tmp = text.indexOf("$tmp = Join-Path (New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir 'update')).FullName ($Product + '.exe')");
    const size = text.indexOf("if ($size -ne [long]$info['size'])");
    const sha = text.indexOf("if ($sha -ne $info['sha256'].ToLower())");
    const modern = text.indexOf('if (-not (Test-Modern $tmp))');
    const manifest = text.indexOf("Get-HubText ('/install/manifest/' + $Product + '/' + $info['channel'] + '/' + $info['version'])");
    const verify = text.indexOf('& $verifier verify-self --manifest $mf --file $tmp --target $os --product $Product');
    const run = text.indexOf('Move-IntoPlace $tmp $Exe');
    expect(tmp).toBeGreaterThan(0);
    const order = [tmp, size, sha, modern, manifest, verify, run];
    expect([...order].sort((x, y) => x - y)).toEqual(order);
    // An installed agent that knows verify-self is the verifier (trust carried over).
    expect(text).toContain('if (Test-Modern $Exe) { $verifier = $Exe }');
    expect(text.slice(verify)).toContain('if ($LASTEXITCODE -ne 0) { Stop-Install 65');
    // RT-3067: the keyless 1.4.51 cannot verify; the new binary checks itself, verify-self is never skipped.
    const keyless = text.indexOf("if ($installed -eq '1.4.51' -and $verifier -eq $Exe) { $verifier = $tmp;");
    expect(keyless).toBeGreaterThan(text.indexOf('if (Test-Modern $Exe) { $verifier = $Exe }'));
    expect(keyless).toBeLessThan(verify);
    const fin = text.slice(text.indexOf('  } finally {', text.indexOf('function Install-Agent')));
    expect(fin).toContain('foreach ($f in @($tmp, $mf))');
    expect(fin).toContain('Remove-Item -Force $f');
  });

  it('hands off to dl-agent install with the hub list, the target and the options', async () => {
    const text = await installScript(BASE, [BASE, 'https://b.test']);
    expect(text).toContain("foreach ($h in ('https://hub.test,https://b.test' -split ','))");
    const argv = text.slice(text.indexOf("$argv = @('install')"), text.indexOf('Move-IntoPlace $tmp $Exe'));
    expect(argv).toContain('if ($Target) { $argv += $Target }');
    expect(argv).toContain("$argv += @('--hub', $hubs, '--data', $Data, '--link-timeout', [string]$LinkTimeout)");
    for (const o of ['--sql-name', '--sql-auth', '--sql-server', '--sql-user', '--sql-prompt', '--reenroll', '--no-defender', '--setup', '--replace']) {
      expect(argv).toContain(`'${o}'`);
    }
    // -Channel only picks the build: it is not handed over as the machine's channel.
    expect(argv).not.toContain('$Channel');
    expect(text).toContain('elseif (-not $lane) { $lane = Get-InstalledChannel $Data }');
    expect(text).toContain("if ($rc -ne 0) { Stop-Install $rc");
  });

  it('leaves Defender alone with another antivirus and never has the binary edit it (RT-0361)', async () => {
    const text = await (await get('/install.ps1')).text();
    // No download to %TEMP%: the build lands in the install folder.
    expect(text).not.toContain('GetTempPath');
    const trust = text.indexOf('    Set-AvTrust $InstallDir $Data');
    expect(trust).toBeGreaterThan(0);
    expect(trust).toBeLessThan(text.indexOf("$tmp = Join-Path (New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir 'update')).FullName ($Product + '.exe')"));
    const fn = text.slice(text.indexOf('function Set-AvTrust'), text.indexOf('function Get-Sha256'));
    // Another antivirus: warn with what to trust, return before any Defender cmdlet.
    const others = fn.indexOf('if ($others.Count -gt 0)');
    expect(others).toBeGreaterThan(0);
    // Upfront only which antivirus; what to trust comes with a block-like failure (RT-3073).
    expect(fn.slice(others, fn.indexOf('return', others))).not.toContain('Trusted application');
    expect(fn).toContain('$DlState.AvOthers = $others');
    expect(fn.indexOf('return', others)).toBeLessThan(fn.indexOf('Add-MpPreference'));
    expect(fn).not.toContain('Do not monitor application activity');
    const block = text.slice(text.indexOf('function Show-AvBlock'), text.indexOf('$AvServices ='));
    expect(block).toContain('Trusted application');
    expect(block).toContain('Do not monitor application activity');
    // Show-AvBlock runs only where a step failed (a download the antivirus removed).
    for (const m of text.matchAll(/Show-AvBlock;/g)) {
      expect(text.slice(m.index, text.indexOf('\n', m.index))).toContain('Stop-Install');
    }
    expect([...text.matchAll(/Show-AvBlock;/g)].length).toBeGreaterThan(0);
    // Defender only when it is active, in this console.
    expect(fn.indexOf('$mp.AntivirusEnabled')).toBeLessThan(fn.indexOf('Add-MpPreference -ExclusionPath'));
    const detect = text.slice(text.indexOf('$AvServices ='), text.indexOf('function Set-AvTrust'));
    expect(detect).toContain('avp|klnagent');
    expect(detect).toContain('Kaspersky');
    // The binary is always told not to touch Defender; so is the previous installer.
    const argv = text.slice(text.indexOf("$argv = @('install')"), text.indexOf('Invoke-Handoff $tmp'));
    expect(argv).toContain("$argv += '--no-defender'");
    expect(argv).not.toContain('if ($NoDefender)');
    const legacy = text.slice(text.indexOf('function Invoke-Legacy'), text.indexOf('function Install-Agent'));
    expect(legacy).toContain('$p.NoDefender = $true');
  });

  it('hands a build without the installer verbs to the previous installer with the same options', async () => {
    const text = await (await get('/install.ps1')).text();
    const legacy = text.slice(text.indexOf('function Invoke-Legacy'), text.indexOf('function Install-Agent'));
    expect(legacy).toContain("Get-HubText '/install/legacy.ps1'");
    expect(legacy).toContain('Set-StrictMode -Off');
    expect(legacy).toContain('& ([scriptblock]::Create($text)) @p');
    for (const n of ['Code', 'SqlName', 'SqlConnection', 'SqlAuth', 'SqlServer', 'SqlUser', 'Setup', 'SqlPrompt', 'Reenroll', 'NoDefender', 'Replace', 'LinkTimeout']) {
      expect(legacy).toContain(n);
    }
    expect(text).toContain("if ($version) { Stop-Install 78 ($Product + ' ' + $version + ' predates version pinning.')");
  });

  it('offers the old Check-In agent SQL connection to the binary through env (arrival hook)', async () => {
    const text = await (await get('/install.ps1')).text();
    expect(text).not.toContain('__ARRIVAL_SQL__');
    expect(text).toContain(`#<arrival-sql>\n$St = @{ SqlFrom = ''; Secrets = @() }\nfunction Add-Secret([string]$s) { if ($s) { $St.Secrets += $s } }\n${ARRIVAL_LEGACY_SQL_BODY}\n#</arrival-sql>\n`);
    // The arrival slice's reader is the default body, spliced once.
    expect(text.split('function Get-ArrivalLegacySql').length).toBe(2);
    const body = text.indexOf(ARRIVAL_LEGACY_SQL_BODY);
    expect(text.indexOf('function Warn(')).toBeLessThan(body);
    expect(text).toContain('try { return [string](Get-ArrivalLegacySql) }');
    expect(text).toContain("if ($legacy) { $env:DL_AGENT_SQL_LEGACY = $legacy; $env:DL_AGENT_SQL_LEGACY_FROM = $St.SqlFrom }");
    const real = "function Get-ArrivalLegacySql { $St.SqlFrom = 'old'; return 'Server=.;Integrated Security=True;' }";
    const spliced = installScript(BASE, [], real);
    expect(spliced).toContain(real);
    expect(spliced).not.toContain(ARRIVAL_LEGACY_SQL_BODY);
    expect(spliced.split('function Get-ArrivalLegacySql').length).toBe(2);
  });

  it('exits with the code only when unattended; an interactive console stays open', async () => {
    const text = await (await get('/install.ps1')).text();
    expect(text).toContain('$global:LASTEXITCODE = $DlState.Exit');
    expect(text).toContain("$batch = (-not [Environment]::UserInteractive) -or [bool]$SqlAuth");
    expect(text).toContain('if ($DlState.Exit -ne 0 -and $batch) { exit $DlState.Exit }');
    expect(text.match(/\bexit \$/g)?.length).toBe(1);
    expect(text).toContain("Write-Host ($ok + ' Installation complete') -ForegroundColor Green");
    expect(text).toContain("Stop-Install 77 'Not running as Administrator.'");
    // Strict mode and preferences stay inside the installer (iex runs in the caller's scope).
    const main = text.slice(text.indexOf('function Install-Agent'));
    expect(main).toContain("Set-StrictMode -Version 2.0\n  $ErrorActionPreference = 'Stop'\n  $ProgressPreference = 'SilentlyContinue'");
    expect(text.slice(0, text.indexOf('function Install-Agent'))).not.toContain('$ErrorActionPreference');
  });

  it('serves the uninstaller: the agent removes itself, the data folder stays unless -Purge', async () => {
    const res = await get('/uninstall.ps1');
    expect(res.status).toBe(200);
    expect(res.headers.get('Cache-Control')).toContain('no-store');
    const text = await res.text();
    expect(text).toContain(`irm ${BASE}/uninstall.ps1 | iex`);
    expect(text).toContain('[switch]$Purge');
    expect(text).toContain("(& $exe uninstall --help | Out-String) -match 'keep-files'");
    expect(text).toContain("$argv = @('uninstall', '--data', $data)");
    expect(text).toContain("if ($Purge) { $argv += '--purge' }");
    // An older agent: what it leaves is removed here; the data folder only with -Purge.
    expect(text).toContain("& sc.exe delete $Product");
    expect(text).toContain("$task = $Display + ' Watchdog'");
    expect(text).toContain('if ($Purge -and (Test-Path $data)) { Remove-Item -Recurse -Force $data');
    expect(text.match(/\bexit \$/g)?.length).toBe(1);
  });

  it('enrolment codes come with the one-line install command', async () => {
    await createTenant(env, 'demo', true);
    const res = await admin(env, 'POST', '/admin/enroll-codes', { tenant_id: 'demo', site_id: 'hq' });
    expect(res.status).toBe(201);
    const body = (await res.json()) as { code: string; install_command: string };
    expect(body.install_command).toContain(`DownloadString('${BASE}/install.ps1')`);
    expect(body.install_command).toContain(`-Code '${body.code}'`);
    expect(body.install_command).toContain('-bor 3072');
  });
});

describe('install picks the latest build and never downgrades silently (RT-2099)', () => {
  const pwsh = '/Users/imac/.local/share/mise/installs/powershell-core/latest/pwsh';
  const havePwsh = existsSync(pwsh);

  it('writes no version into the script: the build comes from the hub at run time', async () => {
    const text = await installScript(BASE);
    const code = text.split('\n').filter((l) => !l.trimStart().startsWith('#') && !l.includes('KEYLESS-RT-3067')).join('\n');
    expect(code).not.toMatch(/\b\d+\.\d+\.\d+\b/);
    expect(code).toContain("Get-Info $lane $os $version");
  });

  it('upgrades over an older agent, repairs on the same version and refuses a downgrade without -AllowDowngrade', async () => {
    const text = await installScript(BASE);
    expect(text).toContain('[switch]$AllowDowngrade');
    const at = text.indexOf('$installed = Get-InstalledVersion $Exe $Data');
    expect(at).toBeGreaterThan(text.indexOf('$info = Get-Info $lane $os $version'));
    expect(at).toBeLessThan(text.indexOf("$tmp = Join-Path (New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir 'update')).FullName ($Product + '.exe')"));
    const block = text.slice(at, text.indexOf('# The download lands'));
    expect(block).toContain("if ($cmp -gt 0) { Say ('Upgrading '");
    expect(block).toContain("elseif ($cmp -eq 0)");
    expect(block).toContain('elseif ($AllowDowngrade -or $env:DL_AGENT_ALLOW_DOWNGRADE');
    expect(block).toContain('else { Stop-Install 78');
  });

  it('maps the agent exit 73 (old service still marked for deletion) to its own message, apart from 78', async () => {
    const text = await installScript(BASE);
    const at = text.indexOf('if ($rc -eq 73)');
    expect(at).toBeGreaterThan(text.indexOf('Invoke-Handoff $Exe $argv $Data $Exe'));
    expect(at).toBeLessThan(text.indexOf("Stop-Install $rc ('The install stopped"));
    const line = text.slice(at, text.indexOf('\n', at));
    expect(line).toContain('Stop-Install 73');
    expect(line).toContain('khoi dong lai may');
    expect(line).not.toContain('78');
  });

  it.skipIf(!havePwsh)('Compare-Version orders versions by SemVer and Get-InstalledVersion reads the heartbeat', async () => {
    const text = await installScript(BASE);
    const grab = (name: string): string => {
      const s = text.indexOf('function ' + name);
      return text.slice(s, text.indexOf('\n}\n', s) + 3);
    };
    const dir = mkdtempSync(join(tmpdir(), 'dl-ver-'));
    writeFileSync(join(dir, 'heartbeat.json'), '{"at":1,"version":"1.4.7","channel":"stable"}');
    writeFileSync(join(dir, 'x.exe'), '');
    const script = [
      grab('Get-InstalledVersion'),
      grab('Compare-Version'),
      "$r = @()",
      "$r += Compare-Version '1.4.8' '1.4.7'",
      "$r += Compare-Version '1.4.7' '1.4.8'",
      "$r += Compare-Version '1.4.7' '1.4.7'",
      "$r += Compare-Version '1.10.0' '1.9.9'",
      "$r += Compare-Version '1.4.8-canary.1' '1.4.8'",
      "$r += Compare-Version '1.4.8' '1.4.7-canary.3'",
      "$r -join ','",
      "Get-InstalledVersion '" + join(dir, 'x.exe') + "' '" + dir + "'",
      "'[' + (Get-InstalledVersion '" + join(dir, 'missing.exe') + "' '" + dir + "') + ']'",
    ].join('\n');
    const out = execFileSync(pwsh, ['-NoProfile', '-Command', script], { encoding: 'utf8' }).trim().split(/\r?\n/);
    expect(out).toEqual(['1,-1,0,1,-1,1', '1.4.7', '[]']);
  });
});

describe('install info and download', () => {
  it('describes the latest build for a target as key=value lines with the hub clock', async () => {
    expect((await admin(env, 'PUT', '/admin/releases/dl-agent/1.2.0', manifestText('1.2.0', 'canary', T0))).status).toBe(200);
    const res = await get('/install/info/dl-agent/canary/windows-x86_64');
    expect(res.status).toBe(200);
    expect(res.headers.get('Cache-Control')).toContain('no-cache');
    const lines = Object.fromEntries((await res.text()).trim().split('\n').map((l) => l.split('=') as [string, string]));
    expect(lines).toMatchObject({
      version: '1.2.0',
      target: 'windows-x86_64',
      sha256: 'ab'.repeat(32),
      size: '123',
      server_time: String(T0),
      download: '/install/download/dl-agent/canary/1.2.0/windows-x86_64',
    });
  });

  it('picks the latest release of the channel, not the other channel (RT-2099)', async () => {
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.4.7', manifestText('1.4.7', 'canary', T0 - 20));
    expect((await admin(env, 'POST', '/admin/releases/dl-agent/1.4.7/promote', { manifest: manifestText('1.4.7', 'stable', T0), force: true, reason: 'bootstrap' })).status).toBe(200);
    setNow(T0 + 10);
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.4.8', manifestText('1.4.8', 'canary', T0 + 10));
    const ver = async (lane: string): Promise<string> => /version=(\S+)/.exec(await (await get('/install/info/dl-agent/' + lane + '/windows-x86_64')).text())![1]!;
    expect(await ver('stable')).toBe('1.4.7');
    expect(await ver('canary')).toBe('1.4.8');
  });

  it('names the available targets when the machine needs a build the release lacks', async () => {
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.2.0', manifestText('1.2.0', 'canary', T0));
    const res = await get('/install/info/dl-agent/canary/windows7-x86');
    expect(res.status).toBe(404);
    expect(await res.json()).toMatchObject({ error: 'no_artifact', target: 'windows7-x86', available: ['windows-x86_64'] });
    expect((await get('/install/info/dl-agent/stable/windows-x86_64')).status).toBe(404);
    expect((await get('/install/info/dl-agent/beta/windows-x86_64')).status).toBe(400);
    expect((await get('/install/info/dl-agent/canary/Windows%20XP')).status).toBe(400);
  });

  it('streams a build stored on the hub without a signed agent', async () => {
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.2.0', hubManifest('1.2.0'));
    env.ARTIFACTS.store.set('dl-agent/1.2.0/windows-x86_64/dl-agent.exe', new Uint8Array([1, 2, 3]));
    const res = await get('/install/download/dl-agent/canary/1.2.0/windows-x86_64');
    expect(res.status).toBe(200);
    expect(res.headers.get('Cache-Control')).toContain('no-store');
    expect(new Uint8Array(await res.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]));
    // The agent route stays signed-only.
    expect((await get('/v1/artifacts/dl-agent/1.2.0/windows-x86_64/dl-agent.exe')).status).toBe(401);
  });

  it('redirects builds hosted elsewhere and 404s unknown versions', async () => {
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.2.0', manifestText('1.2.0', 'canary', T0));
    const res = await get('/install/download/dl-agent/canary/1.2.0/windows-x86_64');
    expect(res.status).toBe(302);
    expect(res.headers.get('Location')).toBe('https://dl.test/a.exe');
    expect((await get('/install/download/dl-agent/canary/9.9.9/windows-x86_64')).status).toBe(404);
  });

  it('describes a pinned version on either channel and serves its signed manifest', async () => {
    const text = manifestText('1.2.0', 'canary', T0);
    await admin(env, 'PUT', '/admin/releases/dl-agent/1.2.0', text);
    const res = await get('/install/info/dl-agent/stable/windows-x86_64?version=1.2.0');
    expect(res.status).toBe(200);
    const lines = Object.fromEntries((await res.text()).trim().split('\n').map((l) => l.split('=') as [string, string]));
    expect(lines).toMatchObject({ version: '1.2.0', channel: 'canary', download: '/install/download/dl-agent/canary/1.2.0/windows-x86_64' });
    expect((await get('/install/info/dl-agent/stable/windows-x86_64?version=9.9.9')).status).toBe(404);
    expect((await get('/install/info/dl-agent/stable/windows-x86_64?version=latest')).status).toBe(400);
    const m = await get('/install/manifest/dl-agent/canary/1.2.0');
    expect(m.status).toBe(200);
    expect(m.headers.get('Cache-Control')).toContain('no-store');
    expect(await m.text()).toBe(text);
    expect((await get('/install/manifest/dl-agent/stable/1.2.0')).status).toBe(404);
    expect((await get('/install/manifest/dl-agent/canary/x.y')).status).toBe(400);
  });
});

describe('install heals the service, retries known failures and runs detached (RT-3073)', () => {
  const pwsh = '/Users/imac/.local/share/mise/installs/powershell-core/latest/pwsh';
  const havePwsh = existsSync(pwsh);
  const grabFrom = (text: string, name: string): string => {
    const s = text.indexOf('function ' + name);
    return text.slice(s, text.indexOf('\n}\n', s) + 3);
  };

  it('recreates the service key Windows lost before running the binary, with the values the agent installs', async () => {
    const text = await installScript(BASE);
    const fn = grabFrom(text, 'Repair-SvcKey');
    expect(fn).toContain("$key = 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\' + $name");
    expect(fn).toContain('if ((Test-Path $key) -or -not (Test-SvcKnown $name)) { return');
    for (const v of ["'Type' -PropertyType DWord -Value 16", "'Start' -PropertyType DWord -Value 2", "'ErrorControl' -PropertyType DWord -Value 1", "'DelayedAutostart' -PropertyType DWord -Value 1", "'ImagePath' -PropertyType ExpandString -Value ('\"' + $exe + '\" run --data ' + $d)", "'ObjectName' -PropertyType String -Value 'LocalSystem'"]) {
      expect(fn).toContain(v);
    }
    expect(fn).toContain('is missing too: installing it fresh.');
    expect(fn).toContain("Say ('Fixed: recreated the service key ' + $key + '.')");
    expect(grabFrom(text, 'Get-SvcDisplay')).toContain("if ($name -eq 'dl-agent') { return 'DevLibrary Agent' }");
    expect(grabFrom(text, 'Test-SvcKnown')).toContain('& sc.exe query $name');
    // Preflight first, then the binary; the binary runs through the hand-off only.
    const handoff = grabFrom(text, 'Invoke-Handoff');
    expect(handoff.indexOf('Repair-SvcKey $Product $svcExe $data')).toBeLessThan(handoff.indexOf('& $exe @argv'));
    expect(text).not.toContain('& $tmp @argv');
    expect(text).toContain('Invoke-Handoff $Exe $argv $Data $Exe\n    $rc = $DlState.Rc');
  });

  it('fixes the known failures and runs the step once more before printing a hint', async () => {
    const text = await installScript(BASE);
    const table = grabFrom(text, 'Repair-AfterFailure');
    expect(table).toContain("if ($rc -eq 73 -or $text -match 'os error 1072|marked for deletion')");
    expect(table).toContain('$f = Wait-SvcGone $Product 90');
    expect(table).toContain("$busy = $text -match 'os error (1056|1061)'");
    expect(table).toContain('$f = Stop-SvcBusy $Product (Split-Path $exe)');
    expect(table).toContain('$f = Repair-SvcKey $Product $exe $data');
    expect(grabFrom(text, 'Stop-SvcBusy')).toContain('$r = Stop-SvcForce $name $dir');
    expect(grabFrom(text, 'Wait-SvcGone')).toContain('[void](Close-SvcHolders)');
    const handoff = grabFrom(text, 'Invoke-Handoff');
    expect(handoff).toContain('for ($try = 1; $try -le 2; $try++)');
    expect(handoff).toContain("Say ('Fixed: ' + $fixed + '. Running the install step again.')");
    // The human hint (exit 73 text, Stop-Install) comes only after the hand-off and its retry.
    expect(text.indexOf('if ($rc -eq 73)')).toBeGreaterThan(text.indexOf('Invoke-Handoff $Exe $argv $Data $Exe'));
  });

  it('drops no helper file: the download takes the fixed name dl-agent.exe and runs directly (RT-3082)', async () => {
    const text = await installScript(BASE);
    // Kaspersky flags a random setup file, a .cmd and a cmd.exe /c task as a dropper.
    expect(text).not.toMatch(/-setup-/);
    expect(text).not.toMatch(/\.cmd\b/i);
    expect(text).not.toMatch(/cmd\.exe/i);
    expect(text).not.toMatch(/schtasks\.exe \/Create/);
    // No random file name. The install report's random id (RT-3072) names no file, and PowerShell 2.0 has no New-Guid.
    expect(text.replace(/# -- install report \(RT-3072\)[\s\S]*?# -- end install report/, '')).not.toContain('NewGuid');
    expect(text).toContain("$tmp = Join-Path (New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir 'update')).FullName ($Product + '.exe')");
    const place = text.indexOf('Move-IntoPlace $tmp $Exe');
    expect(place).toBeGreaterThan(text.indexOf('& $verifier verify-self'));
    expect(place).toBeLessThan(text.indexOf('Invoke-Handoff $Exe $argv $Data $Exe'));
    expect(grabFrom(text, 'Move-IntoPlace')).toContain('$r = Stop-SvcForce $Product (Split-Path $dst)');
  });

  it('force-stops a service stuck Starting so dl-agent.exe can be replaced (RT-3082 follow-up)', async () => {
    const text = await installScript(BASE);
    const force = grabFrom(text, 'Stop-SvcForce');
    // Pending or refused (1061): no 20 s wait, kill by PID at once with restarts suspended first.
    expect(force).toContain("if ($state -match 'Pending' -or $refused) { $wait = 0 }");
    expect(force).toContain('$refused = ($r.Code -eq 1061');
    expect(force.indexOf('Suspend-SvcRecovery $name')).toBeLessThan(force.indexOf('Stop-ProcHard $procId'));
    expect(force).toContain('$procId = Get-SvcPid $name');
    expect(force).toContain('$n = Stop-DirProcs $dir');
    expect(force).toContain("Wait-FileFree (Join-Path $dir ($name + '.exe')) 30");
    const pid = grabFrom(text, 'Get-SvcPid');
    expect(pid).toContain('$s.ProcessId');
    expect(pid).toContain("Invoke-Sc ('queryex \"' + $name + '\"')");
    const hard = grabFrom(text, 'Stop-ProcHard');
    expect(hard).toContain('Stop-Process -Id $procId -Force');
    expect(hard).toContain('& taskkill.exe /F /T /PID $procId');
    expect(hard).toContain('$procId -eq $PID');
    // Leftover dl-agent.exe processes under the install dir, never this PowerShell.
    const dirProcs = grabFrom(text, 'Get-DirProcs');
    expect(dirProcs).toContain('$_.ProcessId -ne $PID');
    expect(dirProcs).toContain('ExecutablePath).ToLower().StartsWith($root)');
    // Recovery restart suppressed during the replace and put back to what the agent installs.
    expect(grabFrom(text, 'Suspend-SvcRecovery')).toContain('reset= 0 actions= ""');
    expect(grabFrom(text, 'Suspend-SvcRecovery')).toContain('/DISABLE');
    const resume = grabFrom(text, 'Resume-SvcRecovery');
    expect(resume).toContain('reset= 3600 actions= restart/1000/restart/2000/restart/30000');
    expect(resume).toContain('start= delayed-auto');
    expect(resume).toContain('/ENABLE');
    expect(grabFrom(text, 'Move-IntoPlace')).toContain('finally { if ($r -and $r.Suspended) { Resume-SvcRecovery $Product } }');
    expect(grabFrom(text, 'Wait-FileFree')).toContain("[IO.File]::Open($path, 'Open', 'ReadWrite', 'None')");
    // -ForceStop only force-stops and exits.
    expect(text).toContain('[switch]$ForceStop,');
    expect(text).toContain('if ($ForceStop) { Invoke-ForceStop; $global:LASTEXITCODE = $DlState.Exit; return }\nInstall-Agent\n');
    expect(grabFrom(text, 'Invoke-ForceStop')).toContain('$r = Stop-SvcForce $Product $dir');
    // Every program run ends in .exe.
    expect(text).toContain("Join-Path $env:SystemRoot 'System32\\sc.exe'");
  });


  it.skipIf(!havePwsh)('parses as PowerShell with no errors', async () => {
    const dir = mkdtempSync(join(tmpdir(), 'dl-ps-'));
    const path = join(dir, 'install.ps1');
    writeFileSync(path, await installScript(BASE, [BASE]));
    const cmd = '$t = $null; $e = $null; [void][System.Management.Automation.Language.Parser]::ParseFile($env:DL_PS_FILE, [ref]$t, [ref]$e); $e.Count';
    const out = execFileSync(pwsh, ['-NoProfile', '-Command', cmd], { encoding: 'utf8', env: { ...process.env, DL_PS_FILE: path } }).trim();
    expect(out).toBe('0');
  });

  it.skipIf(!havePwsh)('runs dl-agent.exe directly and retries a fixed failure once', async () => {
    const text = await installScript(BASE);
    const dir = mkdtempSync(join(tmpdir(), 'dl-run-'));
    const fake = join(dir, 'fake.sh');
    writeFileSync(fake, '#!/bin/sh\nn=$(cat "$0.n" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$0.n"\n[ "$n" -ge 2 ] && exit 0\nexit 78\n', { mode: 0o755 });
    const script = [
      "function Say([string]$m) { }",
      "function Warn([string]$m) { }",
      "$Product = 'dl-agent'",
      "$DlState = @{ Demo = $false }",
      grabFrom(text, 'Invoke-Handoff'),
      "function Repair-SvcKey { '' }",
      "function Repair-AfterFailure { 'recreated the missing service key' }",
      "Invoke-Handoff '" + fake + "' @('install') '" + dir + "' 'x'",
      "'retry=' + $DlState.Rc",
      "function Repair-AfterFailure { '' }",
      "Remove-Item '" + fake + ".n'",
      "Invoke-Handoff '" + fake + "' @('install') '" + dir + "' 'x'",
      "'once=' + $DlState.Rc",
    ].join('\n');
    const out = execFileSync(pwsh, ['-NoProfile', '-Command', script], { encoding: 'utf8' }).trim().split(/\r?\n/);
    expect(out).toEqual(['retry=0', 'once=78']);
  });
});
