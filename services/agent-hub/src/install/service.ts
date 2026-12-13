/**
 * RT-3073: the service repair, remediation table and direct run of `/install.ps1`, spliced in
 * at `__SERVICE_BLOCK__` before `Install-Agent` runs. The owner's rule: the same one-line command
 * just works, with no manual recovery command. PowerShell 2.0 syntax, ASCII, no backticks and no
 * dollar-brace (raw template literal).
 */
export const SERVICE_BLOCK = String.raw`# RT-3073: the install step repairs what it can and runs direct, so the same one-line command
# just works: a service Windows still lists without its registry key is recreated, known failures
# (os error 2, 1072 marked for deletion, 1056/1061 busy) are fixed and the step retried once, and
# the step runs directly as dl-agent.exe (RT-3082: no helper file, no scheduled task).
function Get-SvcDisplay([string]$name) {
  if ($name -eq 'dl-agent') { return 'DevLibrary Agent' }
  return $name
}

function Test-SvcKnown([string]$name) {
  $ErrorActionPreference = 'Continue'
  & sc.exe query $name 2>&1 | Out-Null
  return ($LASTEXITCODE -eq 0)
}

function Get-SvcWmi([string]$name) {
  try { return @(Get-WmiObject Win32_Service -Filter ("Name='" + $name + "'") -ErrorAction Stop)[0] }
  catch { Warn ('Could not read the ' + $name + ' service state: ' + $_.Exception.Message); return $null }
}

# The service Windows still lists (sc.exe query) with its HKLM key deleted: every change to it
# fails with os error 2 until the key is back with the values the agent installs.
function Repair-SvcKey([string]$name, [string]$exe, [string]$data) {
  $key = 'HKLM:\SYSTEM\CurrentControlSet\Services\' + $name
  if ((Test-Path $key) -or -not (Test-SvcKnown $name)) { return '' }
  Warn ('Windows still lists the ' + $name + ' service but its registry key is missing; recreating it.')
  if (-not (Test-Path $exe)) { Say ('The agent program ' + $exe + ' is missing too: installing it fresh.') }
  $d = $data
  if ($d -match ' ') { $d = '"' + $d + '"' }
  try {
    New-Item -Path $key -Force | Out-Null
    New-ItemProperty -Path $key -Name 'Type' -PropertyType DWord -Value 16 -Force | Out-Null
    New-ItemProperty -Path $key -Name 'Start' -PropertyType DWord -Value 2 -Force | Out-Null
    New-ItemProperty -Path $key -Name 'ErrorControl' -PropertyType DWord -Value 1 -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DelayedAutostart' -PropertyType DWord -Value 1 -Force | Out-Null
    New-ItemProperty -Path $key -Name 'ImagePath' -PropertyType ExpandString -Value ('"' + $exe + '" run --data ' + $d) -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DisplayName' -PropertyType String -Value (Get-SvcDisplay $name) -Force | Out-Null
    New-ItemProperty -Path $key -Name 'ObjectName' -PropertyType String -Value 'LocalSystem' -Force | Out-Null
    Say ('Fixed: recreated the service key ' + $key + '.')
    return 'recreated the missing service key'
  } catch {
    Warn ('Could not recreate the service key ' + $key + ': ' + $_.Exception.Message)
    return ''
  }
}

# Services and Task Manager windows keep a deleted service open (1072 marked for deletion).
function Close-SvcHolders {
  $n = 0
  try { $procs = @(Get-WmiObject Win32_Process -Filter "Name='mmc.exe' OR Name='taskmgr.exe'" -ErrorAction Stop) }
  catch { Warn ('Could not list the Services and Task Manager windows: ' + $_.Exception.Message); return 0 }
  foreach ($p in $procs) {
    if ($p.Name -ne 'taskmgr.exe' -and [string]$p.CommandLine -notmatch 'services\.msc') { continue }
    try { Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop; $n++ }
    catch { Warn ('Could not close ' + $p.Name + ': ' + $_.Exception.Message) }
  }
  if ($n -gt 0) { Say ('Closed ' + $n + ' Services/Task Manager window(s) holding the old service.') }
  return $n
}

function Wait-SvcGone([string]$name, [int]$seconds) {
  if (-not (Test-SvcKnown $name)) { return 'Windows finished removing the old service' }
  Say ('Windows is still removing the old ' + $name + ' service (marked for deletion); waiting up to ' + $seconds + ' s.')
  $start = Get-Date
  $closed = $false
  while (((Get-Date) - $start).TotalSeconds -lt $seconds) {
    Start-Sleep -Seconds 3
    if (-not (Test-SvcKnown $name)) { return 'waited for Windows to finish removing the old service' }
    if (-not $closed -and ((Get-Date) - $start).TotalSeconds -ge 15) { $closed = $true; [void](Close-SvcHolders) }
  }
  Warn ('Windows still holds the old ' + $name + ' service after ' + $seconds + ' s.')
  return ''
}

# A service stuck starting or stopping (1056 already running, 1061 cannot accept control).
function Stop-SvcBusy([string]$name) {
  $ErrorActionPreference = 'Continue'
  $s = Get-SvcWmi $name
  if (-not $s -or $s.State -eq 'Stopped') { return '' }
  Say ('The ' + $name + ' service is ' + $s.State + '; stopping it before trying again.')
  & sc.exe stop $name 2>&1 | Out-Null
  $start = Get-Date
  while (((Get-Date) - $start).TotalSeconds -lt 20) {
    Start-Sleep -Seconds 2
    $s = Get-SvcWmi $name
    if (-not $s -or $s.State -eq 'Stopped') { return 'stopped the busy service' }
  }
  if ($s.ProcessId) {
    try { Stop-Process -Id $s.ProcessId -Force -ErrorAction Stop; Start-Sleep -Seconds 2; return 'ended the stuck service process' }
    catch { Warn ('Could not end the ' + $name + ' service process: ' + $_.Exception.Message) }
  }
  return ''
}

# The remediation table: what the failed step said (exit code, output) and the fix for it.
function Repair-AfterFailure([int]$rc, [string]$text, [string]$exe, [string]$data) {
  $fixed = @()
  if ($rc -eq 73 -or $text -match 'os error 1072|marked for deletion') {
    $f = Wait-SvcGone $Product 90
    if ($f) { $fixed += $f }
  }
  $busy = $text -match 'os error (1056|1061)'
  if (-not $busy) {
    $s = Get-SvcWmi $Product
    $busy = ($s -and [string]$s.State -match 'Pending')
  }
  if ($busy) {
    $f = Stop-SvcBusy $Product
    if ($f) { $fixed += $f }
  }
  # os error 2 on the service config, or the key gone for any other reason.
  $f = Repair-SvcKey $Product $exe $data
  if ($f) { $fixed += $f }
  return ($fixed -join '; ')
}

# RT-3082: the verified download (dl-agent.exe.new) takes the fixed name dl-agent.exe, so the
# program that installs is the one named dl-agent: no helper file, no scheduled task.
# A running service holds the old file, so it is stopped first.
function Move-IntoPlace([string]$src, [string]$dst) {
  $ErrorActionPreference = 'Continue'
  if (Test-Path $dst) {
    $f = Stop-SvcBusy $Product
    if ($f) { Say ('Replacing ' + $dst + ': ' + $f + '.') }
  }
  $err = ''
  for ($i = 0; $i -lt 15; $i++) {
    try { Move-Item -Force -Path $src -Destination $dst -ErrorAction Stop; return }
    catch { $err = $_.Exception.Message; Start-Sleep -Seconds 2 }
  }
  throw ('Could not put ' + $dst + ' in place: ' + $err)
}

# The hand-off to the signed binary: preflight repair, the install step run directly, the known
# failures fixed and the step run once more. The exit code lands in $DlState.Rc (the binary's
# own output goes straight to this window, so nothing here is captured).
function Invoke-Handoff([string]$exe, $argv, [string]$data, [string]$svcExe) {
  [void](Repair-SvcKey $Product $svcExe $data)
  $rc = 1
  for ($try = 1; $try -le 2; $try++) {
    & $exe @argv
    $rc = $LASTEXITCODE
    if ($rc -eq 0 -or $rc -eq 3010 -or $try -eq 2) { break }
    $fixed = Repair-AfterFailure $rc '' $svcExe $data
    if (-not $fixed) { break }
    Say ('Fixed: ' + $fixed + '. Running the install step again.')
  }
  $DlState.Rc = $rc
}
`;
