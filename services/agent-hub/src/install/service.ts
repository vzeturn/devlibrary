/**
 * RT-3073: the service repair, remediation table and detached run of `/install.ps1`, spliced in
 * at `__SERVICE_BLOCK__` before `Install-Agent` runs. The owner's rule: the same one-line command
 * just works, with no manual recovery command. PowerShell 2.0 syntax, ASCII, no backticks and no
 * dollar-brace (raw template literal).
 */
export const SERVICE_BLOCK = String.raw`# RT-3073: the install step repairs what it can and runs detached, so the same one-line command
# just works: a service Windows still lists without its registry key is recreated, known failures
# (os error 2, 1072 marked for deletion, 1056/1061 busy) are fixed and the step retried once, and
# the step runs as a one-shot SYSTEM task that a closed window or a dropped session does not stop.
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

# Detached only when nothing needs this console: no prompt (SQL login, -Setup, -Demo), the SQL
# settings already saved, and arguments a .cmd line carries as they are.
function Test-Detachable([string]$data, $argv) {
  if ($env:DL_AGENT_NO_DETACH -eq '1') { return $false }
  if ($SqlPrompt -or $SqlAuth -or $SqlServer -or $SqlUser -or $Setup -or $DlState.Demo) { return $false }
  if ($data -match ' ') { return $false }
  if (-not (Test-Path (Join-Path $data 'sql.json'))) { return $false }
  if (-not $Code -and -not (Test-Path (Join-Path $data 'identity.json'))) { return $false }
  if (($Code + $SqlConnection) -match '[^\x20-\x7e]') { return $false }
  foreach ($a in $argv) { if ([string]$a -match '"' -or [string]$a -match '\\$') { return $false } }
  return $true
}

# A secret for the task: a file only SYSTEM and Administrators can read, deleted by the task's
# first lines (the same folder already keeps sql.json).
function Write-RunSecret([string]$path, [string]$value) {
  $ErrorActionPreference = 'Continue'
  [IO.File]::WriteAllText($path, '')
  & icacls.exe $path /inheritance:r /grant:r '*S-1-5-18:F' '*S-1-5-32-544:F' 2>&1 | Out-Null
  if ($LASTEXITCODE -ne 0) {
    Remove-Item -Force $path -ErrorAction SilentlyContinue
    Warn 'Could not lock down a file for the install task; running the step in this window.'
    return $false
  }
  [IO.File]::WriteAllText($path, $value)
  return $true
}

function Remove-RunSecrets([string]$data) {
  foreach ($k in @('install-run.k1', 'install-run.k2')) {
    $f = Join-Path $data $k
    if (Test-Path $f) {
      try { Remove-Item -Force $f -ErrorAction Stop } catch { Warn ('Could not remove ' + $f + ': ' + $_.Exception.Message) }
    }
  }
}

# The .cmd the task runs: secrets read and deleted, the step with its output in the log, then
# its exit code next to the log.
function New-InstallRunCmd([string]$exe, $argv, [string]$log, $secrets) {
  $lines = @('@echo off')
  $lines += ('cd /d "' + $log.Substring(0, $log.LastIndexOf('\')) + '"')
  foreach ($k in @($secrets.Keys | Sort-Object)) {
    $lines += ('set /p ' + $k + '=<"' + $secrets[$k] + '"')
    $lines += ('del /f /q "' + $secrets[$k] + '"')
  }
  $cmd = '"' + $exe + '"'
  foreach ($a in $argv) { $cmd += (' "' + ([string]$a).Replace('%', '%%') + '"') }
  $lines += ($cmd + ' > "' + $log + '" 2>&1 < NUL')
  $lines += ('> "' + $log + '.exit" echo %ERRORLEVEL%')
  return ($lines -join [Environment]::NewLine)
}

function Remove-InstallTask {
  $ErrorActionPreference = 'Continue'
  & schtasks.exe /Delete /TN ($Product + '-install') /F 2>&1 | Out-Null
}

# Starts the step as a one-shot SYSTEM task; the log path, or '' to run it in this window.
function Start-InstallRun([string]$exe, $argv, [string]$data) {
  $ErrorActionPreference = 'Continue'
  $task = $Product + '-install'
  $old = (Get-Date).AddDays(-30)
  Get-ChildItem -Path $data -Filter 'install-*.log*' -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTime -lt $old } | Remove-Item -Force -ErrorAction SilentlyContinue
  $log = Join-Path $data ('install-' + (Get-Date).ToString('yyyyMMdd-HHmmss') + '.log')
  $secrets = @{}
  if ($Code) {
    $f = Join-Path $data 'install-run.k1'
    if (-not (Write-RunSecret $f $Code)) { return '' }
    $secrets['DL_AGENT_ENROLL_CODE'] = $f
  }
  if ($SqlConnection) {
    $f = Join-Path $data 'install-run.k2'
    if (-not (Write-RunSecret $f $SqlConnection)) { Remove-RunSecrets $data; return '' }
    $secrets['DL_AGENT_SQL_CONNECTION'] = $f
  }
  $cmd = Join-Path $data 'install-run.cmd'
  [IO.File]::WriteAllText($cmd, (New-InstallRunCmd $exe $argv $log $secrets), [Text.Encoding]::ASCII)
  [IO.File]::WriteAllText((Join-Path $data 'install-run.txt'), $log, [Text.Encoding]::ASCII)
  & schtasks.exe /Create /F /TN $task /RU SYSTEM /RL HIGHEST /SC ONCE /ST 00:00 /TR ('cmd.exe /c ' + $cmd) 2>&1 | Out-Null
  if ($LASTEXITCODE -eq 0) { & schtasks.exe /Run /TN $task 2>&1 | Out-Null }
  if ($LASTEXITCODE -ne 0) {
    Warn ('Could not start the install as a Windows task (schtasks exit ' + $LASTEXITCODE + '); running it in this window.')
    Remove-InstallTask
    Remove-RunSecrets $data
    return ''
  }
  $start = Get-Date
  while (-not (Test-Path $log) -and ((Get-Date) - $start).TotalSeconds -lt 20) { Start-Sleep -Milliseconds 500 }
  if (Test-Path $log) { return $log }
  & schtasks.exe /End /TN $task 2>&1 | Out-Null
  Remove-InstallTask
  Remove-RunSecrets $data
  Warn 'The install task did not start within 20 s; running the step in this window.'
  return ''
}

# A detached step still running: its .cmd or the downloaded setup program is alive.
function Test-InstallLive {
  $f = "CommandLine LIKE '%install-run.cmd%' OR Name LIKE '" + $Product + "-setup-%'"
  try { return (@(Get-WmiObject Win32_Process -Filter $f -ErrorAction Stop).Count -gt 0) }
  catch { Warn ('Could not list running processes: ' + $_.Exception.Message); return $true }
}

# The log of a detached step started earlier and not finished (no exit file yet), else ''.
function Get-InstallRun([string]$data) {
  $p = Join-Path $data 'install-run.txt'
  if (-not (Test-Path $p)) { return '' }
  $log = ([IO.File]::ReadAllText($p)).Trim()
  if (-not $log -or -not (Test-Path $log) -or (Test-Path ($log + '.exit'))) { return '' }
  if ((Get-Item $log).LastWriteTime -lt (Get-Date).AddMinutes(-60)) { return '' }
  if (-not (Test-InstallLive)) { return '' }
  return $log
}

# Shows the log as it grows and answers @{ Rc; Text } once the step has written its exit code.
function Wait-InstallRun([string]$log) {
  Say ('The install runs as a Windows task; closing this window or losing the remote session does not stop it. Log: ' + $log)
  $exitFile = $log + '.exit'
  $pos = [long]0
  $pend = ''
  $all = New-Object System.Text.StringBuilder
  $dec = [Text.Encoding]::UTF8.GetDecoder()
  $buf = New-Object byte[] 8192
  $chars = New-Object char[] 8200
  $start = Get-Date
  $tick = 0
  $rc = 1
  while ($true) {
    $done = Test-Path $exitFile
    try {
      $fs = New-Object IO.FileStream $log, 'Open', 'Read', 'ReadWrite'
      try {
        [void]$fs.Seek($pos, 'Begin')
        while (($n = $fs.Read($buf, 0, $buf.Length)) -gt 0) {
          $pos += $n
          $cc = $dec.GetChars($buf, 0, $n, $chars, 0)
          $sb = New-Object System.Text.StringBuilder
          [void]$sb.Append($chars, 0, $cc)
          $pend += $sb.ToString()
        }
      } finally { $fs.Close() }
    } catch {
      if ($done) { Warn ('Could not read the install log ' + $log + ': ' + $_.Exception.Message) }
    }
    $parts = @($pend -split '\r?\n')
    for ($i = 0; $i -lt $parts.Count - 1; $i++) { Write-Host $parts[$i]; [void]$all.AppendLine($parts[$i]) }
    $pend = $parts[$parts.Count - 1]
    if ($done) {
      if ($pend) { Write-Host $pend; [void]$all.Append($pend) }
      $t = ([IO.File]::ReadAllText($exitFile)).Trim()
      if ($t -match '^-?\d+$') { $rc = [int]$t } else { Warn ('The install task wrote no exit code (' + $t + ').') }
      break
    }
    $tick++
    if ($tick % 20 -eq 0) {
      if (((Get-Date) - $start).TotalMinutes -ge 30) { Warn ('The install task is still running after 30 min; see ' + $log + '.'); break }
      if (-not (Test-Path $exitFile) -and -not (Test-InstallLive)) { Warn ('The install task ended without an exit code; see ' + $log + '.'); break }
    }
    Start-Sleep -Milliseconds 500
  }
  return @{ Rc = $rc; Text = $all.ToString() }
}

# The hand-off to the signed binary: preflight repair, detached when it can be, the known
# failures fixed and the step run once more. The exit code lands in $DlState.Rc (the binary's
# own output goes straight to this window, so nothing here is captured).
function Invoke-Handoff([string]$exe, $argv, [string]$data, [string]$svcExe) {
  [void](Repair-SvcKey $Product $svcExe $data)
  $detach = Test-Detachable $data $argv
  $rc = 1
  for ($try = 1; $try -le 2; $try++) {
    $text = ''
    $log = ''
    if ($detach) { $log = Start-InstallRun $exe $argv $data }
    if ($log) {
      $run = Wait-InstallRun $log
      Remove-InstallTask
      Remove-RunSecrets $data
      $rc = $run.Rc
      $text = $run.Text
    } else {
      & $exe @argv
      $rc = $LASTEXITCODE
    }
    if ($rc -eq 0 -or $rc -eq 3010 -or $try -eq 2) { break }
    $fixed = Repair-AfterFailure $rc $text $svcExe $data
    if (-not $fixed) { break }
    Say ('Fixed: ' + $fixed + '. Running the install step again.')
  }
  $DlState.Rc = $rc
}
`;
