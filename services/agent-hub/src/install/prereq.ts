/**
 * Prerequisites of the installer on Windows 7 / Server 2008 R2 (RT-2454): TLS 1.2 (Schannel and
 * .NET registry switches) and .NET Framework 4.5 or newer (4.8 offline installer). Spliced into
 * `./script.ts` as `__PREREQ_BLOCK__`; PowerShell 2.0 syntax, no backtick and no dollar-brace
 * (it lives in a raw template literal), ASCII only.
 *
 * The 4.8 installer is the one Microsoft publishes at `DOTNET48.url`. Windows 7 with .NET 3.5
 * cannot speak TLS 1.2 to Microsoft, so the hub streams the same file at
 * `/install/prereq/dotnet48.exe` (the hub accepts the old TLS the box has); the script checks the
 * size and the pinned SHA-256 (measured on the file Microsoft served on 2026-12-08) either way.
 */
export const DOTNET48 = {
  url: 'https://download.microsoft.com/download/f/3/a/f3a6af84-da23-40a5-8d1c-49cc10c8e76f/NDP48-x86-x64-AllOS-ENU.exe',
  sha256: '0a3a390c47e639d0f7fc65b21195fee6b7f65b066f80f70c60fab191d14b7e40',
  size: 121346568,
  /** The hub's path for the same file. */
  hubPath: '/install/prereq/dotnet48.exe',
} as const;

export const PREREQ_BLOCK = String.raw`# -- prerequisites (RT-2454): TLS 1.2 and .NET Framework 4.5+ on Windows 7 / Server 2008 R2.

# Set-StrictMode (RT-2950): every script-scope variable is set before any read, on all paths.
$script:Sp1Skipped = $false

#    Idempotent: what is already there is left alone, so the same line run again after the
#    reboot goes on to the install. Exit 3010 means "restart this PC, then run the same line".
$DotNetMinRelease = 378389
$DotNetOffline = @{ Url = '__DOTNET_URL__'; Sha256 = '__DOTNET_SHA256__'; Size = __DOTNET_SIZE__; HubPath = '__DOTNET_HUB_PATH__' }

# The Release number of .NET Framework 4.x (378389 = 4.5), 0 when there is none.
function Get-DotNetRelease {
  try {
    $k = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full' -ErrorAction Stop
    if ($k.PSObject.Properties['Release']) { return [int]$k.Release }
  } catch { Write-Verbose ('.NET Framework 4.x is not registered: ' + $_.Exception.Message) }
  return 0
}

# Sets a DWORD; true when the value was not already that.
function Set-RegDword([string]$path, [string]$name, [int]$value) {
  if (-not (Test-Path $path)) { [void](New-Item -Path $path -Force) }
  $p = Get-ItemProperty -Path $path -Name $name -ErrorAction SilentlyContinue
  if ($p -and $p.PSObject.Properties[$name] -and ([int]$p.$name) -eq $value) { return $false }
  [void](New-ItemProperty -Path $path -Name $name -Value $value -PropertyType DWord -Force)
  return $true
}

# TLS 1.2 on for Schannel (client and server) and strong crypto for .NET 2.0 and 4.x, 32 and 64 bit.
# True when any value changed.
function Enable-Tls12 {
  $changed = $false
  $base = 'HKLM:\SYSTEM\CurrentControlSet\Control\SecurityProviders\SCHANNEL\Protocols\TLS 1.2'
  foreach ($side in @('Client', 'Server')) {
    if (Set-RegDword ($base + '\' + $side) 'Enabled' 1) { $changed = $true }
    if (Set-RegDword ($base + '\' + $side) 'DisabledByDefault' 0) { $changed = $true }
  }
  $nets = @('HKLM:\SOFTWARE\Microsoft\.NET Framework\v2.0.50727', 'HKLM:\SOFTWARE\Microsoft\.NET Framework\v4.0.30319')
  if (Test-Path 'HKLM:\SOFTWARE\Wow6432Node\Microsoft') {
    $nets += 'HKLM:\SOFTWARE\Wow6432Node\Microsoft\.NET Framework\v2.0.50727'
    $nets += 'HKLM:\SOFTWARE\Wow6432Node\Microsoft\.NET Framework\v4.0.30319'
  }
  foreach ($n in $nets) {
    if (Set-RegDword $n 'SchUseStrongCrypto' 1) { $changed = $true }
    if (Set-RegDword $n 'SystemDefaultTlsVersions' 1) { $changed = $true }
  }
  return $changed
}

# A valid Authenticode signature must be Microsoft's; an old Windows that cannot verify SHA-2
# signatures reports another status, and then the pinned SHA-256 alone vouches for the file.
function Test-MicrosoftSigned([string]$path, [string]$label = 'The .NET Framework installer') {
  if (-not (Get-Command Get-AuthenticodeSignature -ErrorAction SilentlyContinue)) { return }
  $s = Get-AuthenticodeSignature $path
  if ([string]$s.Status -eq 'Valid') {
    if (([string]$s.SignerCertificate.Subject) -notmatch 'O=Microsoft Corporation') { throw ('signed by ' + $s.SignerCertificate.Subject + ', not Microsoft') }
    Say ($label + ' carries a valid Microsoft signature.')
  } else { Warn ('The signature of ' + $label + ' reads as ' + $s.Status + ' (this Windows may lack SHA-2 support); its pinned SHA-256 matched.') }
}

# Downloads the offline installer from the hub (works with the old TLS), then from Microsoft;
# size, SHA-256 and signature are checked either way.
function Get-DotNetInstaller([string]$dest) {
  $why = @()
  foreach ($src in @(($Hub + $DotNetOffline.HubPath), $DotNetOffline.Url)) {
    try {
      Say ('Downloading .NET Framework 4.8 (about 120 MB) from ' + $src)
      (New-Client).DownloadFile($src, $dest)
      $size = (Get-Item $dest).Length
      if ($size -ne $DotNetOffline.Size) { throw ('the download is ' + $size + ' bytes, expected ' + $DotNetOffline.Size) }
      $sha = Get-Sha256 $dest
      if ($sha -ne $DotNetOffline.Sha256) { throw ('SHA-256 mismatch: got ' + $sha) }
      Test-MicrosoftSigned $dest
      return
    } catch {
      $why += ($src + ': ' + $_.Exception.Message)
      Warn ('Download from ' + $src + ' failed: ' + $_.Exception.Message)
      Remove-Item -Force $dest -ErrorAction SilentlyContinue
    }
  }
  Stop-Install 69 ('The .NET Framework 4.8 installer could not be downloaded (' + ($why -join '; ') + ').') 'Install .NET Framework 4.8 by hand (Microsoft offline installer NDP48-x86-x64-AllOS-ENU.exe), then run the same command again; -NoPrereq skips this step.'
}

# On Windows 7 / Server 2008 R2 (NT 6.1): TLS 1.2 switches, then .NET Framework 4.8 when no 4.5+ is there.
# A newer Windows ships .NET 4.5+ and TLS 1.2, so there it only warns.
function Confirm-Prereq([Version]$osVersion, [string]$servicePack) {
  if ($script:Sp1Skipped) { return }
  if ($NoPrereq -or $env:DL_AGENT_NO_PREREQ -eq '1') { Say 'Prerequisite check skipped (-NoPrereq).'; return }
  $rel = Get-DotNetRelease
  $have = ($rel -ge $DotNetMinRelease)
  if ($osVersion.Major -ne 6 -or $osVersion.Minor -ne 1) {
    if (-not $have -and $osVersion.Major -lt 10) { Warn '.NET Framework 4.5 or newer is missing; install it by hand, then run the same command again.' }
    return
  }
  $changed = $false
  try { $changed = [bool](Enable-Tls12) }
  catch { Warn ('TLS 1.2 could not be switched on in the registry: ' + $_.Exception.Message) }
  if ($changed) { Say 'TLS 1.2 switched on for Windows and .NET (registry).' }
  if ($have) { Say ('.NET Framework 4.5 or newer is installed (release ' + $rel + ').'); return }
  if ($servicePack -notmatch 'Service Pack [1-9]') { Stop-Install 78 'Windows 7 / Server 2008 R2 needs Service Pack 1 before .NET Framework 4.5 or newer can be installed.' 'Install Service Pack 1 from Windows Update, restart, then run the same command again (-NoPrereq skips this step).' }
  Say '.NET Framework 4.5 or newer is missing: installing 4.8 (several minutes, no restart is forced).'
  $dir = Join-Path $env:ProgramData ($Product + '-prereq')
  [void](New-Item -ItemType Directory -Force -Path $dir)
  $rc = -1
  try {
    $setup = Join-Path $dir 'NDP48-x86-x64-AllOS-ENU.exe'
    Get-DotNetInstaller $setup
    $rc = (Start-Process -FilePath $setup -ArgumentList '/q', '/norestart' -Wait -PassThru).ExitCode
  } finally {
    try { Remove-Item -Recurse -Force $dir } catch { Warn ('Could not remove ' + $dir + ': ' + $_.Exception.Message) }
  }
  $restart = 'Khoi dong lai may roi chay lai dung lenh nay / Restart this PC, then run the same command again.'
  if ($rc -eq 3010 -or $rc -eq 1641) { Stop-Install 3010 $restart 'The install goes on where it stopped; the same command keeps this machine''s identity.' }
  if ($rc -ne 0) { Stop-Install 70 ('The .NET Framework 4.8 installer stopped (exit ' + $rc + ').') 'It needs Windows updates KB4474419 and KB4490628 on Windows 7 / Server 2008 R2: install them, restart, then run the same command again (-NoPrereq skips this step).' }
  if ((Get-DotNetRelease) -lt $DotNetMinRelease) { Stop-Install 3010 $restart 'The install goes on where it stopped; the same command keeps this machine''s identity.' }
  Say '.NET Framework 4.8 is installed.'
}
# -- Service Pack 1 (RT-2454): Windows 7 / Server 2008 R2 build 7600 cannot run the agent (c0000005 at start).
#    x64 only: the package is downloaded (plain http, no TLS needed; the hub streams it as a fallback),
#    checked against the pinned size and SHA-256 and the Microsoft signature, then installed quietly.
#    Exit 3010 = restart, then run the same line (the .NET step follows on the new build). Skipped or failed:
#    the install goes on without SP1 and .NET 4.8 (Confirm-ServicePack below).
$Sp1Pkg = @{ Url = '__SP1_URL__'; Sha256 = '__SP1_SHA256__'; Size = __SP1_SIZE__; HubPath = '__SP1_HUB_PATH__'; MinFree = __SP1_MIN_FREE__ }

function Get-Sp1Installer([string]$dest) {
  $why = @()
  foreach ($src in @($Sp1Pkg.Url, ($Hub + $Sp1Pkg.HubPath))) {
    try {
      Say ('Downloading Service Pack 1 (about 900 MB) from ' + $src)
      (New-Client).DownloadFile($src, $dest)
      $size = (Get-Item $dest).Length
      if ($size -ne $Sp1Pkg.Size) { throw ('the download is ' + $size + ' bytes, expected ' + $Sp1Pkg.Size) }
      $sha = Get-Sha256 $dest
      if ($sha -ne $Sp1Pkg.Sha256) { throw ('SHA-256 mismatch: got ' + $sha) }
      Test-MicrosoftSigned $dest 'The Service Pack 1 installer'
      return
    } catch {
      $why += ($src + ': ' + $_.Exception.Message)
      Warn ('Download from ' + $src + ' failed: ' + $_.Exception.Message)
      Remove-Item -Force $dest -ErrorAction SilentlyContinue
    }
  }
  throw ('the download failed (' + ($why -join '; ') + ')')
}

# On NT 6.1 build < 7601 (no SP1): installs SP1 (exit 3010: restart, run the same line again). When
# it is skipped (-SkipSP1, -NoPrereq) or cannot be installed (disk, download, installer), the install
# goes on without SP1 and .NET 4.8 (RT-2454 7600 bypass): the agent is Rust and needs neither, and the
# windows7 build starts on 7600 (no implicit TLS). A 32-bit 7600 still stops with 79 (no such build).
# Anything else returns at once.
function Skip-ServicePack([string]$why) {
  $script:Sp1Skipped = $true
  Warn ('Khong co Service Pack 1 (' + $why + '): bo qua SP1 va .NET 4.8, cai tiep ban windows7 / No Service Pack 1 (' + $why + '): skipping SP1 and .NET Framework 4.8 (the agent needs neither), installing the windows7 build.')
}
function Confirm-ServicePack([Version]$osVersion) {
  if (-not ($osVersion.Major -eq 6 -and $osVersion.Minor -eq 1 -and $osVersion.Build -lt 7601)) { return }
  if (-not ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'AMD64')) { Stop-Install 79 'May chua co Service Pack 1: cai KB976932, khoi dong lai, roi chay lai dung lenh nay / This PC has no Service Pack 1: install KB976932, restart, then run the same command again.' 'The 32-bit agent needs Service Pack 1: install the 32-bit one by hand (KB976932).' }
  if ($SkipSP1 -or $env:DL_AGENT_SKIP_SP1 -eq '1') { Skip-ServicePack '-SkipSP1'; return }
  if ($NoPrereq -or $env:DL_AGENT_NO_PREREQ -eq '1') { Skip-ServicePack '-NoPrereq'; return }
  $drive = $env:SystemDrive
  if (-not $drive) { $drive = 'C:' }
  $free = -1
  try { $free = [long](Get-WmiObject Win32_LogicalDisk -Filter ('DeviceID=''' + $drive + '''')).FreeSpace }
  catch { Warn ('Free disk space of ' + $drive + ' could not be read: ' + $_.Exception.Message) }
  if ($free -ge 0 -and $free -lt $Sp1Pkg.MinFree) { Skip-ServicePack ('not enough free space on ' + $drive + ': ' + [long]($free / 1MB) + ' MB free, ' + [long]($Sp1Pkg.MinFree / 1MB) + ' MB needed'); return }
  Say 'Service Pack 1 is missing: installing it (30 to 60 minutes, this PC is restarted by you afterwards; -SkipSP1 skips it).'
  $dir = Join-Path $env:ProgramData ($Product + '-prereq')
  [void](New-Item -ItemType Directory -Force -Path $dir)
  $rc = -1
  $err = ''
  try {
    $setup = Join-Path $dir 'windows6.1-KB976932-X64.exe'
    Say ('Service Pack 1 package: ' + $setup)
    Get-Sp1Installer $setup
    $rc = (Start-Process -FilePath $setup -ArgumentList '/quiet', '/nodialog', '/norestart' -Wait -PassThru).ExitCode
  } catch {
    $err = $_.Exception.Message
  } finally {
    try { Remove-Item -Recurse -Force $dir } catch { Warn ('Could not remove ' + $dir + ': ' + $_.Exception.Message) }
  }
  if ($rc -eq 0 -or $rc -eq 3010 -or $rc -eq 1641) { Stop-Install 3010 'Da cai Service Pack 1. Khoi dong lai may roi chay lai dung lenh nay / Service Pack 1 is installed. Restart this PC, then run the same command again.' 'The install goes on where it stopped; .NET Framework 4.8 follows if it is missing (it may ask for one more restart).' }
  if ($err) { Skip-ServicePack ('it could not be installed: ' + $err); return }
  Skip-ServicePack ('its installer stopped with exit ' + $rc + ', see C:\Windows\Logs\CBS\CBS.log')
}
# -- end Service Pack 1

# -- end prerequisites
`;

/** The Windows 7 / Server 2008 R2 SP1 x64 standalone package (KB976932) on Microsoft's update CDN (plain http). */
export const SP1_X64 = {
  url: 'http://download.windowsupdate.com/msdownload/update/software/svpk/2011/02/windows6.1-kb976932-x64_74865ef2562006e51d7f9333b4a8d45b7a749dab.exe',
  sha256: 'f4d1d418d91b1619688a482680ee032ffd2b65e420c6d2eaecf8aa3762aa64c8',
  size: 947070088,
  /** The Service Pack needs about 4 GB free besides the file. */
  minFreeBytes: 5368709120,
  hubPath: '/install/prereq/sp1-x64.exe',
} as const;

/** Fills the placeholders of {@link PREREQ_BLOCK}. */
export function prereqBlock(): string {
  return PREREQ_BLOCK.split('__DOTNET_URL__')
    .join(DOTNET48.url)
    .split('__DOTNET_SHA256__')
    .join(DOTNET48.sha256)
    .split('__DOTNET_SIZE__')
    .join(String(DOTNET48.size))
    .split('__DOTNET_HUB_PATH__')
    .join(DOTNET48.hubPath)
    .split('__SP1_URL__')
    .join(SP1_X64.url)
    .split('__SP1_SHA256__')
    .join(SP1_X64.sha256)
    .split('__SP1_SIZE__')
    .join(String(SP1_X64.size))
    .split('__SP1_MIN_FREE__')
    .join(String(SP1_X64.minFreeBytes))
    .split('__SP1_HUB_PATH__')
    .join(SP1_X64.hubPath);
}
