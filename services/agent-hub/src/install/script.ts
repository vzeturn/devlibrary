/**
 * The Windows installer served at `/install.ps1` (RT-0164): a thin bootstrap modelled on Claude
 * Code's install.ps1. It downloads the build, checks its size and SHA-256 against the hub, has
 * the release signature checked (`verify-self`), then hands off to the signed binary
 * (`dl-agent install`), which does the machine setup: old copies, service + watchdog, SQL login
 * (hidden password prompt), enrolment, `-Setup`, `-Replace`, link wait. The script itself checks
 * the antivirus (RT-0361): with a third-party one Defender is left alone and the operator is told
 * what to trust; with Defender in charge the exclusion is added here, never by a hidden child
 * PowerShell of the binary. The build is downloaded into the install folder, not %TEMP%.
 *
 * One script for every Windows: it parses and runs on PowerShell 2.0 (Windows 7 / Server 2008
 * R2: WebClient, no JSON cmdlets, no Get-FileHash, no Invoke-RestMethod) and is short enough for
 * `irm <hub>/install.ps1 | iex` on 5.1. A build that predates `dl-agent install` is installed by
 * the previous script (`/install/legacy.ps1`, `./legacyScript.ts`) with the same options.
 * Kept free of backticks and dollar-brace so it can live in a raw template literal; the hub
 * origin replaces `__HUB__`, the hub list `__HUBS__`. The hand-off itself (`./service`, RT-3073)
 * recreates a service key Windows lost, fixes known failures and retries once, and runs detached
 * as a one-shot SYSTEM task so a closed window or a dropped session does not stop it.
 */
import { demoModulesPs } from '../domain/demo';
import { ARRIVAL_LEGACY_SQL_BODY } from './arrival';
import { DEMO_BLOCK } from './demo';
import { legacyInstallScript } from './legacyScript';
import { prereqBlock } from './prereq';
import { rootCertsBlock } from './rootCerts';
import { SERVICE_BLOCK } from './service';

const SCRIPT = String.raw`# DevLibrary Agent installer. PowerShell as Administrator:
#   Windows 10 / Server 2016 and newer:   irm __HUB__/install.ps1 | iex
#   With options:   & ([scriptblock]::Create((irm __HUB__/install.ps1))) -Code XXXX-XXXX -Channel canary
#   Windows 7 / Server 2008 R2 (PowerShell 2.0):
#     try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 } catch { }
#     & ([scriptblock]::Create((New-Object Net.WebClient).DownloadString('__HUB__/install.ps1'))) -Code 'XXXX-XXXX'
# What is missing is asked: enrolment code, SQL login [1] Windows [2] SQL, server, user and the
# password (typed hidden; never a parameter, echoed or logged). Unattended: env DL_AGENT_ENROLL_CODE,
# DL_AGENT_CHANNEL, DL_AGENT_SQL_AUTH (windows|sql), DL_AGENT_SQL_SERVER, DL_AGENT_SQL_USER and
# DL_AGENT_SQL_PASSWORD. Running it again repairs or updates the agent and keeps its identity.
# Target (first argument): stable or canary makes this machine follow that channel; a version
# (major.minor.patch) holds it there until "dl-agent install stable"; auto drops both and follows the hub.
# -Channel only picks the build installed now (the hub keeps assigning the channel).
# The build is always the latest release of the lane at run time (the hub's /install/info), never a version
# written into this script. Running it over an older agent upgrades it in place (identity and config kept);
# over a newer one it stops, unless -AllowDowngrade (or env DL_AGENT_ALLOW_DOWNGRADE=1) says so.
# Options: -SqlPrompt (SQL Server on another machine), -SqlName/-SqlConnection, -Reenroll (new
#   identity), -NoDefender, -LinkTimeout <seconds>, -Setup <sub-command> (its secrets through env
#   DL_AGENT_SETUP_ARGS, removed afterwards), -Replace <service name pattern> (an older per-product
#   agent: its services are stopped and deleted, its files and config stay).
# Windows 7 / Server 2008 R2 (RT-2454): TLS 1.2 is switched on and .NET Framework 4.8 installed when
#   no 4.5+ is there; if Windows wants a restart the script exits 3010 and says so: restart, then run the
#   same line again. -NoPrereq (or env DL_AGENT_NO_PREREQ=1) skips this step.
#   Build 7600 (no SP1): SP1 is installed first; -SkipSP1 (or env DL_AGENT_SKIP_SP1=1), -NoPrereq or a
#   failed SP1 install skips SP1 and .NET 4.8 with one line and installs the windows7 build anyway.
# Demo bench (a test PC, canary, every product module on its demo tenant, then the self test):
#   & ([scriptblock]::Create((irm __HUB__/install.ps1))) -Demo -Code XXXX-XXXX
#   or env DL_AGENT_DEMO=1 (and DL_AGENT_ENROLL_CODE) with the short form. Module codes and URLs come
#   from env DL_AGENT_DEMO_* (or -DemoEnv @{ NAME = 'value' }), reach each enrol tool through the
#   variable it reads, never argv, and are cleared when the script ends; -DemoModules picks modules.
#   POST /admin/demo-bench on the hub answers the code and the list of variables.
# Remove: irm __HUB__/uninstall.ps1 | iex
param(
  [string]$Target = '',
  [string]$Code = $env:DL_AGENT_ENROLL_CODE,
  [string]$Hub = '__HUB__',
  [string]$Channel = $env:DL_AGENT_CHANNEL,
  [string]$Product = 'dl-agent',
  [string]$SqlName = '',
  [string]$SqlConnection = '',
  [switch]$SqlPrompt,
  [string]$SqlAuth = $env:DL_AGENT_SQL_AUTH,
  [string]$SqlServer = $env:DL_AGENT_SQL_SERVER,
  [string]$SqlUser = $env:DL_AGENT_SQL_USER,
  [switch]$Reenroll,
  [switch]$AllowDowngrade,
  [switch]$NoDefender,
  [switch]$NoPrereq,
  [switch]$SkipSP1,
  [int]$LinkTimeout = 120,
  [string]$Setup = '',
  [string[]]$Replace = @(),
  [switch]$Demo,
  [switch]$ForceStop,
  [hashtable]$DemoEnv = @{},
  [string[]]$DemoModules = @()
)

$DlState = @{ Exit = 0; Extra = @($args); Done = $false; AvOthers = @(); Demo = ([bool]$Demo -or ($env:DL_AGENT_DEMO -eq '1')); Log = (New-Object Collections.ArrayList); Step = 'start'; Old = ''; New = ''; Lane = ''; Os = ''; Data = '' }
if ($DemoModules.Count -eq 0 -and $env:DL_AGENT_DEMO_MODULES) { $DemoModules = @(($env:DL_AGENT_DEMO_MODULES -split '[,\s]+') | Where-Object { $_ }) }
$MaxSkew = 240
# Secret env a -Setup sub-command reads (DL_AGENT_SETUP_ARGS too): removed when the installer ends.
$SetupSecrets = @('DL_AGENT_ARRIVAL_TOKEN', 'DL_AGENT_ARRIVAL_PMS', 'DL_AGENT_ARRIVAL_TENANT_KEY', 'DL_AGENT_ARRIVAL_SQL_AUTH', 'DL_AGENT_ARRIVAL_SQL_USER', 'DL_AGENT_SQL_PASSWORD', 'DL_AGENT_EINVOICE_TOKEN', 'DL_AGENT_PMS_CODE')
# Secret env this script hands to the binary: removed when the installer ends.
$HandoffSecrets = @('DL_AGENT_ENROLL_CODE', 'DL_AGENT_SQL_CONNECTION', 'DL_AGENT_SQL_LEGACY', 'DL_AGENT_SQL_LEGACY_FROM', 'DL_AGENT_SETUP_ARGS')

function Add-Log([string]$m) { [void]$DlState.Log.Add($m); if ($DlState.Log.Count -gt 120) { $DlState.Log.RemoveRange(0, 60) } }
function Say([string]$m) { Add-Log $m; Write-Host ('[dl-agent] ' + $m) }
function Warn([string]$m) { Add-Log ('WARN ' + $m); Write-Host ('[dl-agent] ' + $m) -ForegroundColor Yellow }
function UnixNow { [long]([DateTime]::UtcNow - (New-Object DateTime 1970, 1, 1, 0, 0, 0, ([DateTimeKind]::Utc))).TotalSeconds }

# A failure with its exit code and the next step to take.
function Stop-Install([int]$exitCode, [string]$message, [string]$next) {
  $e = New-Object Exception $message
  $e.Data['code'] = $exitCode
  $e.Data['next'] = $next
  throw $e
}

# -- arrival legacy SQL (RT-0164): the old Check-In agent's SQL Server connection is the saved
#    answer when this machine saved none. Get-ArrivalLegacySql (the arrival slice's body from
#    src/install/arrival.ts by default) is spliced below; it needs $St,
#    Add-Secret and Warn. This script prints no transcript, so Add-Secret only keeps the list.
#<arrival-sql>
$St = @{ SqlFrom = ''; Secrets = @() }
function Add-Secret([string]$s) { if ($s) { $St.Secrets += $s } }
__ARRIVAL_SQL__
#</arrival-sql>
# The connection (password included) reaches the binary through env DL_AGENT_SQL_LEGACY only.
function Get-LegacySqlConnection {
  Set-StrictMode -Off
  try { return [string](Get-ArrivalLegacySql) }
  catch { Warn ('The old Check-In agent''s SQL connection was not read: ' + $_.Exception.Message); return '' }
}
# -- end arrival legacy SQL

function New-Client {
  $wc = New-Object Net.WebClient
  $wc.Headers.Add('Cache-Control', 'no-cache')
  $wc.Encoding = [Text.Encoding]::UTF8
  return $wc
}

function Get-WebError($err) {
  $ex = $err.Exception
  while ($ex -and -not ($ex -is [Net.WebException]) -and $ex.InnerException) { $ex = $ex.InnerException }
  return $ex
}

$Unreachable = 'hub unreachable or blocked by a proxy'
function Get-HubText([string]$path) {
  try { return (New-Client).DownloadString($Hub + $path) }
  catch {
    $ex = Get-WebError $_
    $body = ''
    if (($ex -is [Net.WebException]) -and $ex.Response) {
      $r = New-Object IO.StreamReader($ex.Response.GetResponseStream())
      $body = $r.ReadToEnd()
      $r.Close()
    }
    if ($body -match '^\s*\{\s*"error"') { Stop-Install 69 ('The hub refused ' + $path + ': ' + $body) 'Check -Channel or the version asked for; the hub admin can tell which builds are published.' }
    Stop-Install 69 ($Unreachable + ' (' + $Hub + $path + ': ' + $ex.Message + ')') ('Open ' + $Hub + '/healthz in a browser on this PC; allow it in the proxy or firewall, then run again.')
  }
}

function Get-Info([string]$lane, [string]$target, [string]$version) {
  $path = '/install/info/' + $Product + '/' + $lane + '/' + $target
  if ($version) { $path += '?version=' + $version }
  $info = @{}
  foreach ($line in ((Get-HubText $path) -split '\r?\n')) {
    $i = $line.IndexOf('=')
    if ($i -gt 0) { $info[$line.Substring(0, $i)] = $line.Substring($i + 1).Trim() }
  }
  # An HTML page (a proxy's login or block page) or anything else that is not the hub's answer.
  if (-not ($info.ContainsKey('sha256') -and $info.ContainsKey('download') -and $info.ContainsKey('server_time')) -or $info['sha256'] -notmatch '^[0-9a-fA-F]{64}$') {
    Stop-Install 69 ($Unreachable + ': ' + $Hub + ' answered something that is not the installer''s data') ('Open ' + $Hub + '/healthz in a browser on this PC; allow it in the proxy or firewall, then run again.')
  }
  return $info
}

# Called when a just-written file vanished: names the active antivirus and Defender's latest detection,
# and with another antivirus (found by Set-AvTrust) what to trust in it (RT-3073: only on such a failure).
function Show-AvBlock {
  $others = @($DlState.AvOthers)
  if ($others.Count -gt 0) {
    Warn ('Add ' + $Exe + ' as a Trusted application and exclude ' + $InstallDir + ' and ' + $Data + ' from scanning, then run the same command again.')
    if (($others -join ' ') -match 'Kaspersky') { Warn 'Kaspersky: Settings > Threats and exclusions > Specify trusted applications > Add, and choose "Do not monitor application activity".' }
  }
  try {
    foreach ($a in @(Get-WmiObject -Namespace root\SecurityCenter2 -Class AntivirusProduct -ErrorAction Stop)) { Warn ('Antivirus on this PC: ' + $a.displayName) }
  } catch { Warn 'Antivirus list not available (Windows Server has no Security Center).' }
  if (Get-Command Get-MpThreatDetection -ErrorAction SilentlyContinue) {
    try {
      $d = @(Get-MpThreatDetection -ErrorAction Stop | Sort-Object InitialDetectionTime -Descending | Select-Object -First 1)
      if ($d.Count -gt 0) { Warn ('Windows Defender latest detection: id ' + $d[0].ThreatID + ' at ' + $d[0].InitialDetectionTime + ' on ' + ($d[0].Resources -join ', ')) }
    } catch { Warn ('Windows Defender detections not readable: ' + $_.Exception.Message) }
  }
}

# Another antivirus (RT-0361): Defender is passive then, and editing it from an unsigned program
# is what behaviour engines (Kaspersky PDM) flag as a trojan. Security Center names it on client
# Windows; Windows Server has none, so running services are matched too.
$AvServices = '^(avp|klnagent|ekrn|vsserv|bdredline|avast|avg|mcafee|mfemms|sophos|sepmasterservice|ntrtscan|bkav|csfalconservice)'
$AvDisplays = 'Kaspersky|ESET |Bitdefender|Avast|AVG Antivirus|McAfee|Sophos|Symantec|Norton|Trend Micro|Bkav|CMC Antivirus|Malwarebytes|SentinelOne'
function Get-OtherAv {
  $names = @()
  try {
    foreach ($a in @(Get-WmiObject -Namespace root\SecurityCenter2 -Class AntivirusProduct -ErrorAction Stop)) {
      if ($a.displayName -and ([string]$a.displayName) -notmatch 'Defender|Microsoft') { $names += [string]$a.displayName }
    }
  } catch { Write-Verbose ('Security Center not readable (Windows Server has none): ' + $_.Exception.Message) }
  foreach ($s in @(Get-Service -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Running' })) {
    if ($s.DisplayName -match 'Defender|Microsoft') { continue }
    if ($s.Name -match $AvServices -or $s.DisplayName -match $AvDisplays) { $names += [string]$s.DisplayName }
  }
  return @($names | Select-Object -Unique)
}

# With another antivirus: Defender is left alone and the operator is told what to trust. With
# Defender in charge: its exclusion is added here, in this visible console, before the download;
# the binary is always told --no-defender so it never starts a hidden PowerShell for it.
function Set-AvTrust([string]$installDir, [string]$data) {
  $others = @(Get-OtherAv)
  if ($others.Count -gt 0) {
    Warn ('Antivirus on this PC: ' + ($others -join ', ') + '. Windows Defender is left alone (it is passive).')
    # What to trust is printed by Show-AvBlock, only when a step fails the way a block does (RT-3073).
    $DlState.AvOthers = $others
    return
  }
  if ($NoDefender -or -not (Get-Command Add-MpPreference -ErrorAction SilentlyContinue)) { return }
  try {
    $mp = Get-MpComputerStatus -ErrorAction Stop
    if (-not $mp.AntivirusEnabled) { Say 'Windows Defender is not active: no exclusion added.'; return }
    Add-MpPreference -ExclusionPath @($installDir, $data) -ErrorAction Stop
    Say ('Windows Defender exclusion added for ' + $installDir + ' and ' + $data)
  } catch { Warn ('Windows Defender exclusion not added: ' + $_.Exception.Message) }
}

function Get-Sha256([string]$path) {
  $s = [IO.File]::OpenRead($path)
  try { $h = [Security.Cryptography.SHA256]::Create().ComputeHash($s) } finally { $s.Close() }
  return ([BitConverter]::ToString($h) -replace '-', '').ToLower()
}

# True when the binary has the installer verbs (help is printed on stdout, exit 0).
function Test-Modern([string]$exe) {
  if (-not (Test-Path $exe)) { return $false }
  return ((& $exe --help | Out-String) -match 'verify-self')
}

# The channel this machine follows now: its local choice, else its last heartbeat, else stable.
function Get-InstalledChannel([string]$data) {
  $choice = Join-Path $data 'update-channel'
  if (Test-Path $choice) {
    $c = ([IO.File]::ReadAllText($choice)).Trim()
    if ($c -eq 'stable' -or $c -eq 'canary') { return $c }
  }
  $beat = Join-Path $data 'heartbeat.json'
  if (Test-Path $beat) {
    $m = [regex]::Match([IO.File]::ReadAllText($beat), '"channel"\s*:\s*"(stable|canary)"')
    if ($m.Success) { return $m.Groups[1].Value }
  }
  return 'stable'
}

# The version of the agent installed here: its last heartbeat's, '' when no agent is installed.
function Get-InstalledVersion([string]$exe, [string]$data) {
  if (-not (Test-Path $exe)) { return '' }
  $beat = Join-Path $data 'heartbeat.json'
  if (-not (Test-Path $beat)) { return '' }
  $m = [regex]::Match([IO.File]::ReadAllText($beat), '"version"\s*:\s*"(\d+\.\d+\.\d+[-+0-9A-Za-z.]*)"')
  if ($m.Success) { return $m.Groups[1].Value }
  return ''
}

# SemVer precedence of two versions: -1, 0 or 1 (a pre-release is older than its release).
function Compare-Version([string]$a, [string]$b) {
  $pa = $a -split '[-+]', 3
  $pb = $b -split '[-+]', 3
  $na = $pa[0] -split '\.'
  $nb = $pb[0] -split '\.'
  for ($i = 0; $i -lt 3; $i++) {
    $x = [long]$na[$i]
    $y = [long]$nb[$i]
    if ($x -lt $y) { return -1 }
    if ($x -gt $y) { return 1 }
  }
  $ra = ($a -match '^[^-+]+-')
  $rb = ($b -match '^[^-+]+-')
  if ($ra -and -not $rb) { return -1 }
  if ($rb -and -not $ra) { return 1 }
  if ($ra -and $rb) { return [Math]::Sign([string]::CompareOrdinal($pa[1], $pb[1])) }
  return 0
}

# The previous installer, for a build without the installer verbs; same options.
function Invoke-Legacy([string]$lane) {
  $p = @{ Hub = $Hub; Channel = $lane; Product = $Product; LinkTimeout = $LinkTimeout; Replace = $Replace }
  $named = @{ Code = $Code; SqlName = $SqlName; SqlConnection = $SqlConnection; SqlAuth = $SqlAuth; SqlServer = $SqlServer; SqlUser = $SqlUser; Setup = $Setup }
  foreach ($k in @($named.Keys)) { if ($named[$k]) { $p[$k] = $named[$k] } }
  if ($SqlPrompt) { $p.SqlPrompt = $true }
  if ($Reenroll) { $p.Reenroll = $true }
  # Set-AvTrust already handled Defender (RT-0361).
  $p.NoDefender = $true
  $text = Get-HubText '/install/legacy.ps1'
  if ($text -notmatch 'DevLibrary Agent installer') { Stop-Install 69 ($Unreachable + ': /install/legacy.ps1 is not the installer') ('Open ' + $Hub + '/healthz in a browser on this PC, then run again.') }
  Set-StrictMode -Off
  & ([scriptblock]::Create($text)) @p
}

# -- install report (RT-3072): what this run did, sent to the hub so a failure on a customer PC is seen at once.
#    Best effort and never in the way: a 5 s timeout, every error swallowed, nothing asked. Secrets (codes, keys,
#    tokens, passwords, connection strings) and user names in paths are removed here and again by the hub.
#    Opt out: env DL_AGENT_NO_REPORT=1. The enrolment code is never sent, only its SHA-256 (names the customer).
function Protect-Text([string]$t) {
  if (-not $t) { return '' }
  foreach ($s in @($Code, $env:DL_AGENT_SQL_PASSWORD, $env:DL_AGENT_SQL_CONNECTION)) { if ($s -and $s.Length -ge 4) { $t = $t.Replace($s, '<redacted>') } }
  $t = [regex]::Replace($t, '(?i)(-(?:Code|SqlConnection|SqlPassword|Password|Token|Secret|ApiKey|DemoEnv)\s+)(''[^'']*''|"[^"]*"|\S+)', '$1<redacted>')
  $t = [regex]::Replace($t, '(?i)\b(Server|Data Source|Initial Catalog|Database|User ID|Uid|Password|Pwd|Integrated Security|Trusted_Connection)\s*=\s*[^;\r\n]*', '$1=<redacted>')
  $t = [regex]::Replace($t, '(?i)\b([\w.-]*(?:password|passwd|pwd|secret|token|api[-_]?key|private[-_]?key|authorization|credential)[\w.-]*)\s*([=:])\s*(?:(?:Bearer|Basic)\s+)?(''[^'']*''|"[^"]*"|\S+)', '$1$2<redacted>')
  $t = [regex]::Replace($t, '(?i)\bcode\s*([=:])\s*(''[^'']*''|"[^"]*"|\S+)', 'code$1<redacted>')
  $t = [regex]::Replace($t, '(?i)\b(Bearer|Basic)\s+[\w.~+/=-]{8,}', '$1 <redacted>')
  $t = [regex]::Replace($t, '\b[A-Z0-9]{4}-[A-Z0-9]{4}(-[A-Z0-9]{4})*\b', '<code>')
  $t = [regex]::Replace($t, '(?i)([A-Z]:\\Users\\)[^\\/\s''"]+', '$1<user>')
  $t = [regex]::Replace($t, '\b(?![0-9a-fA-F]{32,}\b)[A-Za-z0-9+/_-]{40,}={0,2}', '<redacted>')
  return $t
}

function Format-JsonString([string]$s) {
  $bs = [string][char]92
  $sb = New-Object Text.StringBuilder
  [void]$sb.Append('"')
  foreach ($ch in $s.ToCharArray()) {
    $n = [int]$ch
    if ($n -eq 34) { [void]$sb.Append($bs + '"') }
    elseif ($n -eq 92) { [void]$sb.Append($bs + $bs) }
    elseif ($n -lt 32 -or $n -gt 126) { [void]$sb.Append($bs + 'u' + $n.ToString('x4')) }
    else { [void]$sb.Append($ch) }
  }
  [void]$sb.Append('"')
  return $sb.ToString()
}

# The last lines of the newest agent log (the binary's own words about a failed install), '' when none.
function Get-AgentLogTail([string]$data) {
  try {
    $dir = Join-Path $data 'logs'
    if (-not (Test-Path $dir)) { return @() }
    $f = @(Get-ChildItem $dir -Filter '*.log' | Sort-Object LastWriteTime -Descending | Select-Object -First 1)
    if ($f.Count -eq 0 -or $f[0].Length -gt 4MB) { return @() }
    $lines = [IO.File]::ReadAllLines($f[0].FullName)
    if ($lines.Count -gt 25) { $lines = $lines[($lines.Count - 25)..($lines.Count - 1)] }
    return @($lines)
  } catch { return @() }
}

function Send-InstallReport([string]$outcome, [int]$rc, [string]$message) {
  try {
    if ($env:DL_AGENT_NO_REPORT -eq '1') { return }
    $step = [string]$DlState.Step
    if (73 -eq $rc) { $step = 'service-replace' }
    $id = [guid]::NewGuid().ToString()
    $idFile = ''
    if ($DlState.Data -and (Test-Path $DlState.Data)) {
      $idFile = Join-Path $DlState.Data 'install-id'
      if (Test-Path $idFile) { $old = ([IO.File]::ReadAllText($idFile)).Trim(); if ($old -match '^[A-Za-z0-9-]{8,64}$') { $id = $old } }
      else { [IO.File]::WriteAllText($idFile, $id) }
    }
    $lines = @($DlState.Log | Select-Object -Last 40)
    if ($outcome -eq 'failure' -and $DlState.Data -and ($step -eq 'install' -or $step -eq 'service-replace')) { $lines += @(Get-AgentLogTail $DlState.Data) }
    $lines = @($lines | Select-Object -Last 40 | ForEach-Object { $x = Protect-Text ([string]$_); if ($x.Length -gt 400) { $x = $x.Substring(0, 400) }; $x })
    $codeHash = ''
    if ($Code) {
      $b = [Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($Code.Trim().ToUpperInvariant()))
      $codeHash = ([BitConverter]::ToString($b) -replace '-', '').ToLower()
    }
    $f = @()
    $f += '"install_id":' + (Format-JsonString $id)
    $f += '"outcome":' + (Format-JsonString $outcome)
    $f += '"step":' + (Format-JsonString $step)
    $f += '"exit_code":' + $rc
    $f += '"error":' + (Format-JsonString ((Protect-Text $message) -replace '^(.{900}).*$', '$1'))
    $f += '"old_version":' + (Format-JsonString ([string]$DlState.Old))
    $f += '"new_version":' + (Format-JsonString ([string]$DlState.New))
    $f += '"channel":' + (Format-JsonString ([string]$DlState.Lane))
    $f += '"target":' + (Format-JsonString ([string]$Target))
    $f += '"os":' + (Format-JsonString ([string]$DlState.Os))
    $f += '"ps_version":' + (Format-JsonString ([string]$PSVersionTable.PSVersion))
    if ($codeHash) { $f += '"code_hash":' + (Format-JsonString $codeHash) }
    $f += '"log":[' + ((@($lines | ForEach-Object { Format-JsonString ([string]$_) })) -join ',') + ']'
    $bytes = [Text.Encoding]::UTF8.GetBytes('{' + ($f -join ',') + '}')
    $req = [Net.HttpWebRequest]::Create($Hub + '/install/report')
    $req.Method = 'POST'
    $req.ContentType = 'application/json'
    $req.Timeout = 5000
    $req.ReadWriteTimeout = 5000
    $req.ContentLength = $bytes.Length
    $stream = $req.GetRequestStream()
    try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Close() }
    $resp = $req.GetResponse()
    $resp.Close()
  } catch { Write-Verbose ('Install report not sent: ' + $_.Exception.Message) }
}
# -- end install report

__PREREQ_BLOCK__
__ROOT_CERTS_BLOCK__
function Install-Agent {
  Set-StrictMode -Version 2.0
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'
  $tmp = ''
  $mf = ''
  try {
    $DlState.Step = 'args'
    if ($DlState.Extra.Count -gt 0) { Stop-Install 78 ('Unknown argument: ' + ($DlState.Extra -join ' ')) 'Options are named (-Code, -Channel, -SqlAuth ...); the only positional one is the target: stable, canary or a version.' }
    if ($Target -notmatch '^(|stable|latest|canary|auto|\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?)$') { Stop-Install 78 ('Unknown target ' + $Target) 'Use stable, canary, auto or an exact version (major.minor.patch).' }
    if ($Channel -notmatch '^(|stable|canary)$') { Stop-Install 78 ('Unknown channel ' + $Channel) 'Use -Channel stable or -Channel canary.' }
    if ($SqlAuth -notmatch '^(|windows|sql)$') { Stop-Install 78 ('Unknown SQL login mode ' + $SqlAuth) 'Use -SqlAuth windows or -SqlAuth sql.' }
    if ($DlState.Demo) {
      if ($Target -and $Target -ne 'canary') { Stop-Install 78 ('-Demo installs the canary build, not ' + $Target + '.') 'Leave the target out (or use canary) with -Demo.' }
      if ($Channel -and $Channel -ne 'canary') { Stop-Install 78 ('-Demo installs the canary build, not -Channel ' + $Channel + '.') 'Leave -Channel out with -Demo.' }
      foreach ($m in $DemoModules) {
        if (@($DemoTable | Where-Object { $_.Module -eq $m }).Count -eq 0) { Stop-Install 78 ('Unknown demo module ' + $m + '.') ('Known modules: ' + ((@($DemoTable | ForEach-Object { $_.Module })) -join ', ') + '.') }
      }
      $Target = 'canary'
    } elseif ($DemoModules.Count -gt 0 -or $DemoEnv.Count -gt 0) { Stop-Install 78 '-DemoModules and -DemoEnv go with -Demo.' 'Add -Demo, or leave them out.' }
    $DlState.Step = 'admin'
    $me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { Stop-Install 77 'Not running as Administrator.' 'Open PowerShell with "Run as administrator" and paste the command again.' }
    try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 }
    catch { Write-Verbose ('This PowerShell cannot ask for TLS 1.2 (old .NET runtime): ' + $_.Exception.Message) }

    $DlState.Step = 'prereq'
    $v = [Environment]::OSVersion.Version
    if ($v.Major -lt 6 -or ($v.Major -eq 6 -and $v.Minor -lt 1)) { Stop-Install 78 ('Windows NT ' + $v + ' is too old.') 'Windows 7 / Server 2008 R2 or newer is needed.' }
    # NT 6.1 build 7600 (no SP1): install SP1 before any download of the agent; skipped or failed, go on without SP1 and .NET 4.8 (RT-2454 7600 bypass).
    Confirm-ServicePack $v
    $os = 'windows'
    if ($v.Major -lt 10) { $os = 'windows7' }
    $arch = 'x86'
    if ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'AMD64' -or $env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { $arch = 'x86_64' }
    $os = $os + '-' + $arch
    $DlState.Os = $os
    Confirm-Prereq $v ([Environment]::OSVersion.ServicePack)
    Confirm-RootCerts $v

    $pf = $env:ProgramW6432
    if (-not $pf) { $pf = $env:ProgramFiles }
    $Exe = Join-Path $pf ('DevLibrary\' + $Product + '\' + $Product + '.exe')
    $Data = Join-Path $env:ProgramData $Product
    $InstallDir = Split-Path $Exe
    $DlState.Data = $Data

    # The build to download: the target's, else -Channel's, else the channel this machine follows.
    $version = ''
    $lane = $Channel
    if ($Target -match '^\d') { $version = $Target; $lane = 'stable' }
    elseif ($Target -eq 'canary') { $lane = 'canary' }
    elseif ($Target -and $Target -ne 'auto') { $lane = 'stable' }
    elseif (-not $lane) { $lane = Get-InstalledChannel $Data }

    $DlState.Step = 'info'
    $DlState.Lane = $lane
    $info = Get-Info $lane $os $version
    $skew = (UnixNow) - [long]$info['server_time']
    if ([Math]::Abs($skew) -gt $MaxSkew) {
      Warn ('The clock is off by ' + $skew + ' s; trying to resync with w32tm.')
      & w32tm.exe /resync /force | Out-Null
      $info = Get-Info $lane $os $version
      $skew = (UnixNow) - [long]$info['server_time']
      if ([Math]::Abs($skew) -gt $MaxSkew) { Stop-Install 78 ('The clock is off by ' + $skew + ' s; the hub refuses agents more than 5 min off.') 'Set the date, time and time zone of this PC, then run again.' }
    }
    # Latest of the lane over what is installed: upgrade in place, repair on the same version, no silent downgrade.
    $installed = Get-InstalledVersion $Exe $Data
    $DlState.Old = $installed
    $DlState.New = [string]$info['version']
    if ($info['channel']) { $DlState.Lane = [string]$info['channel'] }
    if ($installed) {
      $cmp = Compare-Version $info['version'] $installed
      if ($cmp -gt 0) { Say ('Upgrading ' + $Product + ' ' + $installed + ' to ' + $info['version'] + ' (' + $info['channel'] + '); identity and settings are kept.') }
      elseif ($cmp -eq 0) { Say ($Product + ' ' + $installed + ' is already the latest ' + $info['channel'] + ' build; reinstalling to repair.') }
      elseif ($AllowDowngrade -or $env:DL_AGENT_ALLOW_DOWNGRADE -eq '1') { Warn ('Downgrading ' + $Product + ' ' + $installed + ' to ' + $info['version'] + ' (' + $info['channel'] + ') as asked.') }
      else { Stop-Install 78 ($Product + ' ' + $installed + ' is newer than the ' + $info['channel'] + ' build ' + $info['version'] + '; it was not replaced.') 'Run again with -Channel canary for the newer build, or add -AllowDowngrade to go back.' }
    }
    # The download lands in the install folder (Administrators only), not %TEMP%: an unsigned
    # program run from %TEMP% that installs a service is a dropper to behaviour engines (RT-0361).
    foreach ($d in @($InstallDir, $Data)) { if (-not (Test-Path $d)) { [void](New-Item -ItemType Directory -Force -Path $d) } }
    Set-AvTrust $InstallDir $Data
    Say ('Downloading ' + $Product + ' ' + $info['version'] + ' (' + $info['channel'] + ', ' + $os + ') from ' + $Hub)

    $DlState.Step = 'download'
    $tmp = Join-Path (New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir 'update')).FullName ($Product + '.exe')
    try { (New-Client).DownloadFile($Hub + $info['download'], $tmp) }
    catch { $ex = Get-WebError $_; Stop-Install 69 ($Unreachable + ' (download: ' + $ex.Message + ')') 'Run again; if it repeats, allow the hub in the proxy or firewall.' }
    if (-not (Test-Path $tmp)) { Start-Sleep -Seconds 2 }
    if (-not (Test-Path $tmp)) { Show-AvBlock; Stop-Install 69 'The download was removed right after it was written (antivirus).' 'Restore it from the antivirus quarantine or allow the hub''s downloads, then run again.' }
    $DlState.Step = 'verify-download'
    $size = (Get-Item $tmp).Length
    if ($size -ne [long]$info['size']) { Stop-Install 65 ('The download is ' + $size + ' bytes, expected ' + $info['size'] + '.') 'Run again; if it repeats, a proxy is changing downloads.' }
    $sha = Get-Sha256 $tmp
    if ($sha -ne $info['sha256'].ToLower()) { Stop-Install 65 ('SHA-256 mismatch: got ' + $sha + ', expected ' + $info['sha256'] + '.') 'Run again; if it repeats, a proxy is changing downloads.' }

    $DlState.Step = 'verify-self'
    if (-not (Test-Modern $tmp)) {
      if ($version) { Stop-Install 78 ($Product + ' ' + $version + ' predates version pinning.') 'Install a channel instead: stable or canary.' }
      if ($DlState.Demo) { Stop-Install 78 ($Product + ' ' + $info['version'] + ' predates -Demo.') 'Publish a newer canary build, then run again.' }
      Say 'This build predates the new installer: the previous installer runs it.'
      Invoke-Legacy $lane
      return
    }

    # The release signature (Ed25519) over the manifest that names this SHA-256. An installed agent
    # that knows verify-self checks it (trust carried from the previous install); on a new PC the
    # downloaded binary checks itself against the release keys built into it.
    $manifest = Get-HubText ('/install/manifest/' + $Product + '/' + $info['channel'] + '/' + $info['version'])
    if ($manifest -notmatch '^\s*\{') { Stop-Install 69 ($Unreachable + ': the release manifest is not JSON') ('Open ' + $Hub + '/healthz in a browser on this PC, then run again.') }
    $mf = $tmp + '.manifest.json'
    [IO.File]::WriteAllText($mf, $manifest)
    $verifier = $tmp
    if (Test-Modern $Exe) { $verifier = $Exe }
    # dl-agent 1.4.51 was published with no release keys compiled in (RT-3067), so it can verify nothing.
    # Its verdict is meaningless: the downloaded binary checks itself against its own keys, the same
    # trust a new PC gets. Size and SHA-256 above are still checked, and verify-self is never skipped.
    if ($installed -eq '1.4.51' -and $verifier -eq $Exe) { $verifier = $tmp; Warn 'The installed build has no release keys; the new build checks its own release signature.' } # KEYLESS-RT-3067
    & $verifier verify-self --manifest $mf --file $tmp --target $os --product $Product
    if ($LASTEXITCODE -ne 0) { Stop-Install 65 'The download failed the release signature check; it was not run.' 'Run again; if it repeats, tell the hub admin (a proxy or an attacker may be changing downloads).' }

    $DlState.Step = 'install'
    # Hand-off: the binary does the machine setup. Secrets travel in env only, removed below.
    $hubs = $Hub
    foreach ($h in ('__HUBS__' -split ',')) { if ($h -and (($hubs -split ',') -notcontains $h)) { $hubs += ',' + $h } }
    $argv = @('install')
    if ($Target) { $argv += $Target }
    $argv += @('--hub', $hubs, '--data', $Data, '--link-timeout', [string]$LinkTimeout)
    if ($SqlName) { $argv += @('--sql-name', $SqlName) }
    if ($SqlAuth) { $argv += @('--sql-auth', $SqlAuth) }
    if ($SqlServer) { $argv += @('--sql-server', $SqlServer) }
    if ($SqlUser) { $argv += @('--sql-user', $SqlUser) }
    if ($SqlPrompt) { $argv += '--sql-prompt' }
    if ($Reenroll) { $argv += '--reenroll' }
    $argv += '--no-defender'
    if ($Setup) { $argv += @('--setup', $Setup) }
    foreach ($r in $Replace) { if ($r) { $argv += @('--replace', $r) } }
    if ($Code) { $env:DL_AGENT_ENROLL_CODE = $Code }
    if ($SqlConnection) { $env:DL_AGENT_SQL_CONNECTION = $SqlConnection }
    if (-not (Test-Path (Join-Path $Data 'sql.json'))) {
      $legacy = Get-LegacySqlConnection
      if ($legacy) { $env:DL_AGENT_SQL_LEGACY = $legacy; $env:DL_AGENT_SQL_LEGACY_FROM = $St.SqlFrom }
      $legacy = $null
    }
    Move-IntoPlace $tmp $Exe
    Invoke-Handoff $Exe $argv $Data $Exe
    $rc = $DlState.Rc
    if ($rc -eq 73) { Stop-Install 73 'Windows con giu service cu (dang cho xoa) / Windows still holds the old service (marked for deletion).' 'Dong Services/Task Manager hoac khoi dong lai may roi chay lai lenh / Close Services and Task Manager or restart the PC, then run the same command again.' }
    if ($rc -ne 0) { Stop-Install $rc ('The install stopped (exit ' + $rc + ').') 'Fix what the agent named above, then run the same command again: it keeps this machine''s identity.' }
    $DlState.Done = $true
    Send-InstallReport 'success' 0 ''
  } catch {
    $rc = 1
    $next = 'Run the same command again; it keeps this machine''s identity.'
    if ($_.Exception.Data.Contains('code')) { $rc = [int]$_.Exception.Data['code']; $next = [string]$_.Exception.Data['next'] }
    if ($rc -eq 3010) { Write-Host ('[dl-agent] ' + $_.Exception.Message) -ForegroundColor Yellow }
    else { Write-Host ('[dl-agent] FAILED: ' + $_.Exception.Message) -ForegroundColor Red }
    if ($next) { Write-Host ('[dl-agent] Next: ' + $next) -ForegroundColor Yellow }
    $DlState.Exit = $rc
    if ($rc -ne 3010) { Send-InstallReport 'failure' $rc $_.Exception.Message }
  } finally {
    foreach ($f in @($tmp, $mf)) {
      if ($f -and (Test-Path $f)) {
        try { Remove-Item -Force $f } catch { Warn ('Could not remove the temporary file ' + $f + ': ' + $_.Exception.Message) }
      }
    }
    foreach ($n in ($HandoffSecrets + $SetupSecrets)) { Remove-Item ('Env:' + $n) -ErrorAction SilentlyContinue }
  }
}

__DEMO_BLOCK__
__SERVICE_BLOCK__
if ($ForceStop) { Invoke-ForceStop; $global:LASTEXITCODE = $DlState.Exit; return }
Install-Agent
if ($DlState.Demo) {
  try { if ($DlState.Done) { Invoke-Demo } }
  catch { Write-Host ('[dl-agent] Demo FAILED: ' + (Hide-Demo $_.Exception.Message)) -ForegroundColor Red; $DlState.Exit = 1 }
  finally { Clear-DemoEnv }
}
$global:LASTEXITCODE = $DlState.Exit
if ($DlState.Done) {
  $ok = '[dl-agent]'
  if ($PSVersionTable.PSVersion.Major -ge 5) { $ok = [string][char]0x2705 }
  Write-Host ''
  Write-Host ($ok + ' Installation complete') -ForegroundColor Green
}
# Unattended runs (RMM, SYSTEM, -NonInteractive, -SqlAuth) report failure through the exit
# code; an interactive console stays open.
$batch = (-not [Environment]::UserInteractive) -or [bool]$SqlAuth -or (@([Environment]::GetCommandLineArgs() | Where-Object { $_ -match '^-noni' }).Count -gt 0)
if ($DlState.Exit -ne 0 -and $batch) { exit $DlState.Exit }
`;

const ARRIVAL_START = '#<arrival-sql>\n';
const ARRIVAL_END = '#</arrival-sql>\n';

/**
 * The installer with this hub's origin as its default hub, `hubs` (HUB_URLS) as the enrolment
 * fallbacks and `arrivalSql` as the `Get-ArrivalLegacySql` body (by default the old Check-In
 * agent's connection reader from `./arrival`).
 */
export function installScript(origin: string, hubs: readonly string[] = [], arrivalSql: string = ARRIVAL_LEGACY_SQL_BODY): string {
  return SCRIPT.split('__PREREQ_BLOCK__')
    .join(prereqBlock())
    .split('__ROOT_CERTS_BLOCK__')
    .join(rootCertsBlock())
    .split('__SERVICE_BLOCK__')
    .join(SERVICE_BLOCK)
    .split('__DEMO_BLOCK__')
    .join(DEMO_BLOCK.split('__DEMO_MODULES__').join(demoModulesPs()))
    .split('__ARRIVAL_SQL__')
    .join(arrivalSql)
    .split('__HUBS__')
    .join(hubs.join(','))
    .split('__HUB__')
    .join(origin);
}

/** The `Get-ArrivalLegacySql` body `installScript` splices in (whatever its default is). */
export function arrivalSqlOf(script: string): string {
  const start = script.indexOf(ARRIVAL_START);
  const end = script.indexOf(ARRIVAL_END, start);
  if (start < 0 || end < 0) throw new Error('install script without the arrival block');
  const block = script.slice(start + ARRIVAL_START.length, end).split('\n');
  // The block is $St, Add-Secret, then the body.
  return block.slice(2).join('\n').replace(/\n$/, '');
}

/** The previous installer (`/install/legacy.ps1`) with the same arrival body as `/install.ps1`. */
export function legacyScript(origin: string, hubs: readonly string[] = []): string {
  return legacyInstallScript(origin, hubs, arrivalSqlOf(installScript(origin, hubs)));
}

/** The one-liner an admin pastes (PowerShell 2.0 safe, also on .NET 3.5 where 3072 is refused; the code stays out of the URL). */
export function installCommand(origin: string, code: string): string {
  return (
    'try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 } catch { }; ' +
    `& ([scriptblock]::Create((New-Object Net.WebClient).DownloadString('${origin}/install.ps1'))) -Code '${code}'`
  );
}

/** The demo bench one-liner (`POST /admin/demo-bench`): canary, `-Demo`, the one-time code; module codes stay in env. */
export function demoCommand(origin: string, code: string, modules?: readonly string[]): string {
  const pick = modules && modules.length > 0 ? ` -DemoModules ${modules.map((m) => `'${m}'`).join(',')}` : '';
  return `${installCommand(origin, code)} -Demo${pick}`;
}
