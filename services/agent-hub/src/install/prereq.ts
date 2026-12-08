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
function Test-MicrosoftSigned([string]$path) {
  if (-not (Get-Command Get-AuthenticodeSignature -ErrorAction SilentlyContinue)) { return }
  $s = Get-AuthenticodeSignature $path
  if ([string]$s.Status -eq 'Valid') {
    if (([string]$s.SignerCertificate.Subject) -notmatch 'O=Microsoft Corporation') { throw ('signed by ' + $s.SignerCertificate.Subject + ', not Microsoft') }
    Say 'The .NET Framework installer carries a valid Microsoft signature.'
  } else { Warn ('The signature of the .NET Framework installer reads as ' + $s.Status + ' (this Windows may lack SHA-2 support); its pinned SHA-256 matched.') }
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
# -- end prerequisites
`;

/** Fills the placeholders of {@link PREREQ_BLOCK}. */
export function prereqBlock(): string {
  return PREREQ_BLOCK.split('__DOTNET_URL__')
    .join(DOTNET48.url)
    .split('__DOTNET_SHA256__')
    .join(DOTNET48.sha256)
    .split('__DOTNET_SIZE__')
    .join(String(DOTNET48.size))
    .split('__DOTNET_HUB_PATH__')
    .join(DOTNET48.hubPath);
}
