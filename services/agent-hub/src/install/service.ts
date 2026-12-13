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

# RT-3082 follow-up: sc.exe with an exact command line (an empty actions= "" survives every
# PowerShell version). Returns @{ Code; Text }.
function Invoke-Sc([string]$argLine) {
  $psi = New-Object Diagnostics.ProcessStartInfo
  $psi.FileName = Join-Path $env:SystemRoot 'System32\sc.exe'
  $psi.Arguments = $argLine
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.CreateNoWindow = $true
  try {
    $p = [Diagnostics.Process]::Start($psi)
    $o = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    return @{ Code = $p.ExitCode; Text = $o }
  } catch { return @{ Code = -1; Text = $_.Exception.Message } }
}

function Get-SvcPid([string]$name) {
  $s = Get-SvcWmi $name
  if ($s -and $s.ProcessId) { return [int]$s.ProcessId }
  $q = Invoke-Sc ('queryex "' + $name + '"')
  if ([string]$q.Text -match 'PID\s*:\s*(\d+)') { return [int]$matches[1] }
  return 0
}

function Get-WatchdogTask([string]$name) { return ((Get-SvcDisplay $name) + ' Watchdog') }

# No restart while the old program is ended and replaced: the SCM recovery actions are cleared
# and the watchdog task is paused. Resume-SvcRecovery puts back what the agent installs
# (restart after 1 s, 2 s, 30 s, reset after 1 h, non-crash failures counted, delayed auto start).
function Suspend-SvcRecovery([string]$name) {
  $ErrorActionPreference = 'Continue'
  $r = Invoke-Sc ('failure "' + $name + '" reset= 0 actions= ""')
  if ($r.Code -ne 0) { Warn ('Could not pause the ' + $name + ' restart-on-failure setting (sc.exe ' + $r.Code + ').') }
  & schtasks.exe /Change /TN (Get-WatchdogTask $name) /DISABLE 2>&1 | Out-Null
}

function Resume-SvcRecovery([string]$name) {
  $ErrorActionPreference = 'Continue'
  if (-not (Test-SvcKnown $name)) { return }
  $r = Invoke-Sc ('failure "' + $name + '" reset= 3600 actions= restart/1000/restart/2000/restart/30000')
  if ($r.Code -ne 0) { Warn ('Could not restore the ' + $name + ' restart-on-failure setting (sc.exe ' + $r.Code + '); the install step sets it again.') }
  [void](Invoke-Sc ('failureflag "' + $name + '" 1'))
  [void](Invoke-Sc ('config "' + $name + '" start= delayed-auto'))
  & schtasks.exe /Change /TN (Get-WatchdogTask $name) /ENABLE 2>&1 | Out-Null
}

# Ends one process by id: Stop-Process -Force, then taskkill.exe /F /T. Never this PowerShell.
function Stop-ProcHard([int]$procId, [string]$what) {
  $ErrorActionPreference = 'Continue'
  if ($procId -le 0 -or $procId -eq $PID) { return $false }
  try { Stop-Process -Id $procId -Force -ErrorAction Stop }
  catch { Warn ('Stop-Process could not end ' + $what + ' (PID ' + $procId + '): ' + $_.Exception.Message + '; trying taskkill.exe.') }
  Start-Sleep -Seconds 1
  if (-not (Get-Process -Id $procId -ErrorAction SilentlyContinue)) { return $true }
  & taskkill.exe /F /T /PID $procId 2>&1 | Out-Null
  Start-Sleep -Seconds 1
  if (-not (Get-Process -Id $procId -ErrorAction SilentlyContinue)) { return $true }
  Warn ('Could not end ' + $what + ' (PID ' + $procId + ').')
  return $false
}

# Every process started from the install dir (dl-agent.exe leftovers the SCM does not own).
function Get-DirProcs([string]$dir) {
  if (-not $dir) { return @() }
  $root = $dir.TrimEnd('\').ToLower() + '\'
  try { $all = @(Get-WmiObject Win32_Process -ErrorAction Stop) }
  catch { Warn ('Could not list the running programs: ' + $_.Exception.Message); return @() }
  return @($all | Where-Object { $_.ProcessId -ne $PID -and $_.ExecutablePath -and ([string]$_.ExecutablePath).ToLower().StartsWith($root) })
}

function Stop-DirProcs([string]$dir) {
  $n = 0
  foreach ($p in (Get-DirProcs $dir)) {
    if (Stop-ProcHard ([int]$p.ProcessId) ([string]$p.ExecutablePath)) { $n++ }
  }
  return $n
}

# Waits until nothing holds the file (an exclusive open succeeds). '' when free, else who holds it.
function Wait-FileFree([string]$path, [int]$seconds) {
  if (-not (Test-Path $path)) { return '' }
  $start = Get-Date
  while ($true) {
    try { $fs = [IO.File]::Open($path, 'Open', 'ReadWrite', 'None'); $fs.Close(); return '' }
    catch { $err = $_.Exception.Message }
    if (((Get-Date) - $start).TotalSeconds -ge $seconds) { break }
    Start-Sleep -Seconds 2
  }
  $who = @()
  try {
    foreach ($p in @(Get-WmiObject Win32_Process -ErrorAction Stop)) {
      if ($p.ExecutablePath -and ([string]$p.ExecutablePath) -eq $path) { $who += ($p.Name + ' PID ' + $p.ProcessId) }
    }
  } catch { Warn ('Could not list the running programs: ' + $_.Exception.Message) }
  if ($who.Count -gt 0) { return ($path + ' is still in use by ' + ($who -join ', ')) }
  return ($path + ' is still locked (' + $err + '); an antivirus scan or another program holds it')
}

# RT-3082 follow-up: a service stuck Starting (START_PENDING) refuses sc stop (1061) and holds
# dl-agent.exe, so the copy failed. With restarts suspended (the caller resumes them), the
# service process is ended by PID at once (no 20 s wait when it is pending or refused), then
# every program left in the install dir, then the exe must be free within 30 s.
# Returns @{ Done = what was done; Locked = '' or who still holds the exe; Suspended = restarts
# paused, so the caller runs Resume-SvcRecovery }.
function Stop-SvcForce([string]$name, [string]$dir) {
  $ErrorActionPreference = 'Continue'
  $done = @()
  $suspended = $false
  $s = Get-SvcWmi $name
  if ($s -and $s.State -ne 'Stopped') {
    $state = [string]$s.State
    Say ('The ' + $name + ' service is ' + $state + '; stopping it.')
    Suspend-SvcRecovery $name
    $suspended = $true
    $r = Invoke-Sc ('stop "' + $name + '"')
    $refused = ($r.Code -eq 1061 -or [string]$r.Text -match '1061')
    $wait = 20
    if ($state -match 'Pending' -or $refused) { $wait = 0 }
    $start = Get-Date
    while (((Get-Date) - $start).TotalSeconds -lt $wait) {
      Start-Sleep -Seconds 2
      $s = Get-SvcWmi $name
      if (-not $s -or $s.State -eq 'Stopped') { break }
    }
    if ($s -and $s.State -ne 'Stopped') {
      $procId = Get-SvcPid $name
      if ($procId -gt 0 -and (Stop-ProcHard $procId ('the ' + $name + ' service process'))) { $done += 'ended the stuck service process' }
      $start = Get-Date
      while (((Get-Date) - $start).TotalSeconds -lt 10) {
        $s = Get-SvcWmi $name
        if (-not $s -or $s.State -eq 'Stopped') { break }
        Start-Sleep -Seconds 1
      }
    }
    if (-not $s -or $s.State -eq 'Stopped') { $done += 'stopped the service' }
    else { Warn ('Windows still reports the ' + $name + ' service as ' + $s.State + '.') }
  }
  $n = Stop-DirProcs $dir
  if ($n -gt 0) { $done += ('ended ' + $n + ' program(s) left in ' + $dir) }
  $locked = ''
  if ($dir) { $locked = Wait-FileFree (Join-Path $dir ($name + '.exe')) 30 }
  if ($locked) { Warn $locked }
  return @{ Done = ($done -join '; '); Locked = $locked; Suspended = $suspended }
}

# A service stuck starting or stopping (1056 already running, 1061 cannot accept control).
function Stop-SvcBusy([string]$name, [string]$dir) {
  $r = $null
  try { $r = Stop-SvcForce $name $dir; return [string]$r.Done }
  finally { if ($r -and $r.Suspended) { Resume-SvcRecovery $name } }
}

# -ForceStop: only force-stop the agent (support: & ([scriptblock]::Create((irm <hub>/install.ps1))) -ForceStop).
function Invoke-ForceStop {
  $me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
  if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '[dl-agent] FAILED: Not running as Administrator.' -ForegroundColor Red
    Write-Host '[dl-agent] Next: Open PowerShell with "Run as administrator" and paste the command again.' -ForegroundColor Yellow
    $DlState.Exit = 77
    return
  }
  $pf = $env:ProgramW6432
  if (-not $pf) { $pf = $env:ProgramFiles }
  $dir = Join-Path $pf ('DevLibrary\' + $Product)
  $r = $null
  try { $r = Stop-SvcForce $Product $dir }
  finally { if ($r -and $r.Suspended) { Resume-SvcRecovery $Product } }
  if ($r.Locked) {
    Write-Host ('[dl-agent] FAILED: ' + $r.Locked) -ForegroundColor Red
    Write-Host '[dl-agent] Next: Close that program (or restart the PC), then run the install command again.' -ForegroundColor Yellow
    $DlState.Exit = 1
    return
  }
  $what = $r.Done
  if (-not $what) { $what = 'nothing was running' }
  Say ('Force-stop done: ' + $what + '. Now run the install command again.')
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
    $f = Stop-SvcBusy $Product (Split-Path $exe)
    if ($f) { $fixed += $f }
  }
  # os error 2 on the service config, or the key gone for any other reason.
  $f = Repair-SvcKey $Product $exe $data
  if ($f) { $fixed += $f }
  return ($fixed -join '; ')
}

# RT-3082: the verified download (dl-agent.exe.new) takes the fixed name dl-agent.exe, so the
# program that installs is the one named dl-agent: no helper file, no scheduled task.
# A running (or stuck Starting) service holds the old file, so it is force-stopped first, with
# restarts suspended until the file is in place.
function Move-IntoPlace([string]$src, [string]$dst) {
  $ErrorActionPreference = 'Continue'
  $r = $null
  try {
    if (Test-Path $dst) {
      $r = Stop-SvcForce $Product (Split-Path $dst)
      if ($r.Done) { Say ('Replacing ' + $dst + ': ' + $r.Done + '.') }
    }
    $err = ''
    for ($i = 0; $i -lt 15; $i++) {
      try { Move-Item -Force -Path $src -Destination $dst -ErrorAction Stop; return }
      catch { $err = $_.Exception.Message; Start-Sleep -Seconds 2 }
    }
    $held = Wait-FileFree $dst 0
    if ($held) { $err = $err + ' (' + $held + ')' }
    throw ('Could not put ' + $dst + ' in place: ' + $err + '. Support: run the install command with -ForceStop, then again.')
  } finally { if ($r -and $r.Suspended) { Resume-SvcRecovery $Product } }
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
