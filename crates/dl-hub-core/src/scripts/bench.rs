//! RT-3590: the `benchScript.ts` template text, byte for byte; `super::fill` substitutes its markers.

pub const TEXT: &str = r####"# DevLibrary bench bundle: removes the older per-product agents first when the bundle says so (their
# services and scheduled tasks are deleted, their folders renamed to <dir>.bench-old-<time>, never
# deleted; otherwise it only lists them), applies the SQL fixups, installs dl-agent (canary), registers
# the SQL databases, runs each product setup step, then the self test. Run in Windows PowerShell as Administrator:
#   irm <link> | iex
# Run again (or after a reinstall), it offers the SQL Server connection dl-agent already has: Enter keeps it.
# To pass a SQL Server connection instead of answering the prompt (it then sits in the console history):
#   & ([scriptblock]::Create((irm <link>))) -SqlConnection 'Server=.;User Id=sa;Password=...'
# The link carries an enrolment code, works a limited number of times and expires: do not share it.
param([string]$SqlConnection = '')
& {
param([string]$SqlConnection)
$ErrorActionPreference = 'Stop'
__DATA__
$Product = 'dl-agent'
$pf = $env:ProgramW6432
if (-not $pf) { $pf = $env:ProgramFiles }
$Exe = Join-Path $pf ('DevLibrary\' + $Product + '\' + $Product + '.exe')
$Data = Join-Path $env:ProgramData $Product
# Steps point their own install/config/state directories here, away from the older agents' ones.
$BenchDir = Join-Path $Data 'bench'
$St = @{ Log = ''; Sql = ''; Exit = 0; Legacy = @{}; Parts = @{}; Secrets = (New-Object Collections.ArrayList); Results = (New-Object Collections.ArrayList) }
[void]$St.Secrets.Add($Code)

function Hide([string]$m) {
  foreach ($s in $St.Secrets) { if ($s -and $s.Length -ge 4) { $m = $m.Replace($s, '***') } }
  return $m
}
function Out-Line([string]$m, [string]$color) {
  $m = Hide $m
  if ($color) { Write-Host $m -ForegroundColor $color } else { Write-Host $m }
  if ($St.Log) {
    try { Add-Content -Path $St.Log -Value $m -Encoding UTF8 }
    catch { $St.Log = ''; Write-Host ('[bench] Log file disabled: ' + $_.Exception.Message) -ForegroundColor Yellow }
  }
}
function Say([string]$m) { Out-Line ('[bench] ' + $m) '' }
function Warn([string]$m) { Out-Line ('[bench] ' + $m) 'Yellow' }
function Fail([string]$m) { Out-Line ('[bench] ' + $m) 'Red' }
function Good([string]$m) { Out-Line ('[bench] ' + $m) 'Green' }
function Add-Secret([string]$s) { if ($s) { [void]$St.Secrets.Add($s) } }
function Add-Result([string]$step, [string]$result, [string]$note) {
  [void]$St.Results.Add((New-Object PSObject -Property @{ Step = $step; Result = $result; Note = (Hide $note) }))
}
function UnixNow { [long]([DateTime]::UtcNow - (New-Object DateTime 1970, 1, 1, 0, 0, 0, ([DateTimeKind]::Utc))).TotalSeconds }

function Invoke-Agent([string[]]$argv) {
  $eap = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  $St.Exit = -1
  try {
    & $Exe @argv 2>&1 | ForEach-Object { Out-Line ('    ' + [string]$_) '' }
    $St.Exit = $LASTEXITCODE
  } catch {
    Out-Line ('    ' + $_.Exception.Message) 'Red'
  } finally {
    $ErrorActionPreference = $eap
  }
  return ($St.Exit -eq 0)
}

# Sets $vars for the agent process only (it inherits them), then restores what was there before.
# Every value is masked in the output unless its name is in $plain (e.g. the SQL_AUTH word).
function Invoke-WithEnv([hashtable]$vars, [string[]]$argv, [string[]]$plain = @()) {
  $saved = @{}
  try {
    foreach ($k in @($vars.Keys)) {
      $saved[$k] = [Environment]::GetEnvironmentVariable($k)
      if ($plain -notcontains $k) { Add-Secret $vars[$k] }
      Set-Item -Path ('Env:' + $k) -Value $vars[$k]
    }
    return (Invoke-Agent $argv)
  } finally {
    foreach ($k in @($saved.Keys)) {
      if ($null -eq $saved[$k]) { Remove-Item -Path ('Env:' + $k) -ErrorAction SilentlyContinue }
      else { Set-Item -Path ('Env:' + $k) -Value $saved[$k] }
    }
  }
}

function Quote([string]$v) { return '"' + ($v -replace '"', '""') + '"' }
function Bracket([string]$v) { return '[' + ($v -replace '\]', ']]') + ']' }
function Ask([string]$label, [string]$default) {
  $a = Read-Host ($label + ' [' + $default + ']')
  if ($a) { return $a.Trim() } else { return $default }
}
function Read-Secret([string]$label) {
  $sec = Read-Host $label -AsSecureString
  $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec)
  try { return [Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr) } finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
}
function Get-SqlConn([string]$db) { return $St.Sql + 'Database=' + (Quote $db) + ';' }

# sql_grant_service (test copies only): the agent service runs as LocalSystem, so under Windows
# authentication NT AUTHORITY\SYSTEM gets a login, a user and db_owner in each registered database.
# sp_addrolemember keeps SQL Server 2008 working. Failures are reported, never fatal.
function Grant-ServiceLogin($c) {
  $acct = 'NT AUTHORITY\SYSTEM'
  try {
    $cmd = $c.CreateCommand()
    $cmd.CommandText = "IF SUSER_ID(N'NT AUTHORITY\SYSTEM') IS NULL CREATE LOGIN [NT AUTHORITY\SYSTEM] FROM WINDOWS"
    [void]$cmd.ExecuteNonQuery()
  } catch { Warn ('Could not create the SQL login ' + $acct + ': ' + $_.Exception.Message); return }
  foreach ($n in (@($SqlDatabases) + @($SqlGrantCreate))) {
    try {
      if ($SqlGrantCreate -contains $n) {
        # A module creates this database itself on first start (Check-In: SMILE_PICTURE), which
        # LocalSystem may not do: create it here, separately (USE needs it at compile time).
        $cmd = $c.CreateCommand()
        $cmd.CommandText = 'IF DB_ID(@n) IS NULL CREATE DATABASE ' + (Bracket $n)
        [void]$cmd.Parameters.AddWithValue('@n', $n)
        [void]$cmd.ExecuteNonQuery()
      }
      $cmd = $c.CreateCommand()
      $cmd.CommandText = 'USE ' + (Bracket $n) + "; IF USER_ID(N'NT AUTHORITY\SYSTEM') IS NULL CREATE USER [NT AUTHORITY\SYSTEM] FOR LOGIN [NT AUTHORITY\SYSTEM]; EXEC sp_addrolemember N'db_owner', N'NT AUTHORITY\SYSTEM'; USE master;"
      [void]$cmd.ExecuteNonQuery()
      Good ('SQL ' + $n + ': ' + $acct + ' (the agent service) is db_owner.')
      Add-Result ('sql-grant ' + $n) 'ok' $acct
    } catch {
      Warn ('SQL ' + $n + ': could not give ' + $acct + ' access: ' + $_.Exception.Message)
      Add-Result ('sql-grant ' + $n) 'FAILED' $_.Exception.Message
    }
  }
}

# Connects to master with the server part of the connection, then looks up each database by name.
function Use-Sql([string]$base) {
  if (-not $base.EndsWith(';')) { $base += ';' }
  Add-Secret $base
  $c = $null
  try {
    $b = New-Object Data.SqlClient.SqlConnectionStringBuilder $base
    Add-Secret $b.Password
    $c = New-Object Data.SqlClient.SqlConnection ($base + 'Database=master;Connection Timeout=10;')
    $c.Open()
    Good ('SQL Server ' + $c.DataSource + ' answered (version ' + $c.ServerVersion + ').')
    foreach ($n in $SqlNames) {
      $cmd = $c.CreateCommand()
      $cmd.CommandText = 'SELECT DB_ID(@n)'
      [void]$cmd.Parameters.AddWithValue('@n', $n)
      $r = $cmd.ExecuteScalar()
      if ($null -eq $r -or $r -is [DBNull]) { Warn ('Database ' + $n + ' is not on this server: what uses it will fail.') }
      else { Say ('Database ' + $n + ' found.') }
    }
    if ($b.IntegratedSecurity) {
      if ($SqlGrantService) { Grant-ServiceLogin $c }
      else { Warn 'Windows authentication: the agent service runs as LocalSystem, so NT AUTHORITY\SYSTEM needs a login and a user in each database on this SQL Server (or use a SQL login).' }
    }
    # The same connection, field by field, for tools that take them separately ({{SQL_SERVER}} ...).
    if ($b.IntegratedSecurity) { $St.Parts = @{ SQL_SERVER = $b.DataSource; SQL_USER = ''; SQL_PASSWORD = ''; SQL_AUTH = 'windows' } }
    else { $St.Parts = @{ SQL_SERVER = $b.DataSource; SQL_USER = $b.UserID; SQL_PASSWORD = $b.Password; SQL_AUTH = 'sql' } }
    $St.Sql = $base
    return $true
  } catch {
    Fail ('SQL Server did not answer: ' + $_.Exception.Message)
    return $false
  } finally {
    if ($c) { $c.Dispose() }
  }
}

# The server part of the connection dl-agent already holds in sql.json (a rerun or a reinstall), else
# the old Check-In agent's (arrival.ts), or ''.
function Get-SavedSql {
  $f = Join-Path $Data 'sql.json'
  if (-not (Test-Path $f)) { return (Get-ArrivalLegacySql) }
  try {
    $dbs = (Get-Content -Raw -Path $f | ConvertFrom-Json).databases
    foreach ($p in @($dbs.PSObject.Properties | Where-Object { $_ })) {
      $conn = [string]$p.Value.connection
      if (-not $conn -or $conn -match '^\s*sqlserver://') { continue }
      $b = New-Object Data.SqlClient.SqlConnectionStringBuilder $conn
      Add-Secret $b.Password
      [void]$b.Remove('Initial Catalog')
      return ($b.ConnectionString + ';')
    }
  } catch { Warn ('sql.json could not be read (' + $_.Exception.Message + '): asking for SQL Server instead.') }
  return (Get-ArrivalLegacySql)
}
__ARRIVAL__
function Show-Sql([string]$base) {
  $b = New-Object Data.SqlClient.SqlConnectionStringBuilder $base
  if ($b.IntegratedSecurity) { return $b.DataSource + ', Windows authentication' }
  return $b.DataSource + ', SQL login ' + $b.UserID
}

# Asks for SQL Server; the answers start from $saved (the connection dl-agent already has), and an
# empty password keeps the saved one while the server and the login stay the same.
function Read-Sql([string]$saved) {
  $d = @{ server = '.'; auth = '1'; user = 'sa'; pw = '' }
  if ($saved) {
    $sb = New-Object Data.SqlClient.SqlConnectionStringBuilder $saved
    $d.server = $sb.DataSource
    if ($sb.IntegratedSecurity) { $d.auth = '2' } else { $d.user = $sb.UserID; $d.pw = $sb.Password }
  }
  $first = @{ server = $d.server; user = $d.user }
  while ($true) {
    $d.server = Ask 'SQL Server (. = this PC, HOST\INSTANCE or HOST,PORT)' $d.server
    $d.auth = Ask 'Authentication: 1 = SQL login, 2 = Windows' $d.auth
    $base = 'Server=' + (Quote $d.server) + ';'
    if ($d.auth -eq '2') {
      $base += 'Integrated Security=true;'
    } else {
      $d.user = Ask 'SQL login' $d.user
      $keep = $d.pw -and $d.server -eq $first.server -and $d.user -eq $first.user
      $pw = Read-Secret $(if ($keep) { 'Password (Enter keeps the saved one)' } else { 'Password' })
      if (-not $pw -and $keep) { $pw = $d.pw }
      Add-Secret $pw
      $base += 'User Id=' + (Quote $d.user) + ';Password=' + (Quote $pw) + ';'
    }
    if (Use-Sql $base) { return }
    if ((Read-Host 'Try again? (Y/n)') -eq 'n') { Warn 'Going on without SQL Server: steps that need it will fail.'; return }
  }
}

# -SqlConnection wins; else the connection dl-agent already has is kept (Enter) when it still
# connects, so a rerun or a reinstall asks nothing new; else the prompt.
function Select-Sql {
  $saved = Get-SavedSql
  if ($SqlConnection) {
    if (Use-Sql $SqlConnection) { return }
    Warn 'The -SqlConnection given did not connect; asking instead.'
  } elseif ($saved) {
    Say ($(if ($St.SqlFrom) { $St.SqlFrom } else { 'dl-agent already has a SQL Server connection' }) + ': ' + (Show-Sql $saved) + '.')
    if ((Read-Host 'Keep it? (Y/n)') -ne 'n') {
      if (Use-Sql $saved) { Add-Result 'sql-server' 'ok' 'kept the saved connection'; return }
      Warn 'The saved connection no longer connects; asking instead (Enter keeps each saved answer).'
    }
  }
  Read-Sql $saved
}

__LEGACY__
# GO lines (sqlcmd style) split a script into batches; SqlCommand runs one batch at a time.
function Split-Batches([string]$sql) {
  @([regex]::Split($sql, '(?im)^[ \t]*GO[ \t]*;?[ \t]*\r?$') | Where-Object { $_.Trim() })
}
function Get-FixupSql($f) {
  if ($f.Sql64) { return [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($f.Sql64)) }
  Add-Secret $f.Url
  $wc = New-Object Net.WebClient
  $wc.Headers.Add('Cache-Control', 'no-cache')
  $bytes = $wc.DownloadData($f.Url)
  if ($f.Sha256) {
    $h = ([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes)) -replace '-', '').ToLower()
    if ($h -ne $f.Sha256) { throw 'the downloaded SQL does not match its sha256' }
  }
  $text = [Text.Encoding]::UTF8.GetString($bytes)
  if ($text.Length -gt 0 -and [int]$text[0] -eq 0xFEFF) { $text = $text.Substring(1) }
  return $text
}
# One fixup, one transaction: all its batches apply or none. Only its name and counts are printed.
function Invoke-Fixup($f) {
  $step = 'fixup ' + $f.Name + ' (' + $f.Database + ')'
  if (-not $St.Sql) { Fail ('SQL fixup ' + $f.Name + ': no SQL Server connection.'); Add-Result $step 'FAILED' 'no SQL Server connection'; return $false }
  $c = $null
  $tx = $null
  try {
    $batches = @(Split-Batches (Get-FixupSql $f))
    $c = New-Object Data.SqlClient.SqlConnection ((Get-SqlConn $f.Database) + 'Connection Timeout=15;')
    $c.Open()
    $tx = $c.BeginTransaction()
    $rows = 0
    foreach ($batch in $batches) {
      $cmd = $c.CreateCommand()
      $cmd.Transaction = $tx
      $cmd.CommandTimeout = 300
      $cmd.CommandText = $batch
      $n = $cmd.ExecuteNonQuery()
      if ($n -gt 0) { $rows += $n }
    }
    $tx.Commit()
    $tx = $null
    Good ('SQL fixup ' + $f.Name + ' on ' + $f.Database + ': applied (' + $batches.Count + ' batch(es), ' + $rows + ' row(s) changed).')
    Add-Result $step 'ok' ([string]$rows + ' row(s) changed')
    return $true
  } catch {
    $why = $_.Exception.Message
    if ($tx) { try { $tx.Rollback() } catch { Warn ('Rollback failed: ' + $_.Exception.Message) } }
    Fail ('SQL fixup ' + $f.Name + ' on ' + $f.Database + ' failed, nothing applied: ' + $why)
    Add-Result $step 'FAILED' $why
    return $false
  } finally {
    if ($c) { $c.Dispose() }
  }
}

function Resolve-Sql([string]$v) {
  foreach ($p in @('SQL_SERVER', 'SQL_USER', 'SQL_PASSWORD', 'SQL_AUTH')) {
    $ph = '{{' + $p + '}}'
    if ($v.Contains($ph)) {
      if (-not $St.Sql) { throw ('it needs SQL Server for ' + $ph + ' and none is connected') }
      $v = $v.Replace($ph, [string]$St.Parts[$p])
    }
  }
  foreach ($n in $SqlNames) {
    $ph = '{{SQL:' + $n + '}}'
    if ($v.Contains($ph)) {
      if (-not $St.Sql) { throw ('it needs SQL Server for ' + $n + ' and none is connected') }
      $v = $v.Replace($ph, (Get-SqlConn $n))
    }
  }
  return $v
}

function Invoke-SqlAdd([string]$name) {
  $step = 'sql-add ' + $name
  if (-not $St.Sql) { Add-Result $step 'FAILED' 'no SQL Server connection'; return }
  Say ('Registering database ' + $name)
  $ok = Invoke-WithEnv @{ DL_AGENT_SQL_CONNECTION = (Get-SqlConn $name) } @('sql-add', $name, '--data', $Data)
  if ($ok) { $ok = Invoke-Agent @('sql-test', $name, '--data', $Data) }
  if ($ok) { Add-Result $step 'ok' '' } else { Add-Result $step 'FAILED' ('exit code ' + $St.Exit) }
}

function Invoke-Step($s) {
  $name = [string]$s.Setup
  $argv = @()
  foreach ($a in $s.Argv) { $argv += ([string]$a).Replace('{{BENCH_DIR}}', $BenchDir) }
  Say ('Step: dl-agent ' + $name + ' ' + ($argv -join ' '))
  try {
    $vars = @{}
    $plain = @()
    foreach ($k in @($s.Env.Keys)) {
      $raw = [string]$s.Env[$k]
      if ($raw -eq '{{SQL_AUTH}}') { $plain += $k }
      $vars[$k] = Resolve-Sql ($raw.Replace('{{BENCH_DIR}}', $BenchDir))
    }
    if (Invoke-WithEnv $vars (@($name) + $argv + @('--data', $Data)) $plain) { Add-Result $name 'ok' '' }
    else { Fail ('Step ' + $name + ' failed (exit code ' + $St.Exit + '); going on with the next one.'); Add-Result $name 'FAILED' ('exit code ' + $St.Exit) }
  } catch {
    Fail ('Step ' + $name + ' failed: ' + $_.Exception.Message)
    Add-Result $name 'FAILED' $_.Exception.Message
  }
}

function Restart-Agent {
  Say 'Restarting the dl-agent service so the databases and module settings apply...'
  $beat = Join-Path $Data 'heartbeat.json'
  $since = (UnixNow) - 5
  try { Restart-Service -Name $Product -Force -ErrorAction Stop }
  catch { Fail ('Service restart failed: ' + $_.Exception.Message); Add-Result 'restart' 'FAILED' $_.Exception.Message; return }
  $deadline = (UnixNow) + 90
  while ((UnixNow) -lt $deadline) {
    if (Test-Path $beat) {
      $m = [regex]::Match([IO.File]::ReadAllText($beat), '"hub_at"\s*:\s*(\d+)')
      if ($m.Success -and ([long]$m.Groups[1].Value) -ge $since) { Good 'The agent is running and reached the hub.'; Add-Result 'restart' 'ok' ''; return }
    }
    Start-Sleep -Seconds 3
  }
  Warn 'No hub contact within 90 s of the restart; the self test runs anyway.'
  Add-Result 'restart' 'warn' 'no hub contact within 90 s'
}

function Invoke-Selftest {
  $eap = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try { $help = (& $Exe --help 2>&1 | Out-String) } finally { $ErrorActionPreference = $eap }
  if ($help -notmatch '\bselftest\b') {
    Warn 'This dl-agent build has no selftest command yet: self test skipped.'
    Add-Result 'selftest' 'skipped' 'not in this build'
    return
  }
  Say 'Self test (dl-agent selftest --trigger install); the agent uploads the result to the hub.'
  if (Invoke-Agent @('selftest', '--trigger', 'install', '--data', $Data)) { Add-Result 'selftest' 'ok' '' }
  else { Add-Result 'selftest' 'FAILED' ('exit code ' + $St.Exit + ', see the table above') }
}

function Skip-Rest([string]$why) {
  foreach ($n in $SqlDatabases) { Add-Result ('sql-add ' + $n) 'skipped' $why }
  foreach ($s in $Steps) { Add-Result ([string]$s.Setup) 'skipped' $why }
  Add-Result 'selftest' 'skipped' $why
}

# The agent id when dl-agent is installed, running as a service and enrolled for $Tenant; else ''.
function Get-EnrolledAgent {
  $idFile = Join-Path $Data 'identity.json'
  if (-not ((Test-Path $Exe) -and (Test-Path $idFile) -and [bool](Get-Service -Name $Product -ErrorAction SilentlyContinue))) { return '' }
  try { $id = Get-Content -Raw -Path $idFile | ConvertFrom-Json } catch { Warn ('identity.json unreadable (' + $_.Exception.Message + '): installing again.'); return '' }
  if ([string]$id.tenant -ne $Tenant) { return '' }
  return [string]$id.agent_id
}

# SQL Server, fixups, install, databases, steps, restart and self test.
function Invoke-Bench {
  if ($SqlNames.Count -gt 0 -or $SqlParts) {
    Select-Sql
  }

  $fixed = $true
  foreach ($f in $Fixups) { if (-not (Invoke-Fixup $f)) { $fixed = $false } }

  if (-not $fixed) {
    Fail 'A SQL fixup failed: dl-agent is not installed, so nothing runs against a copy that may still reach live services. Fix the cause and run the link again.'
    Add-Result 'install' 'skipped' 'a SQL fixup failed'
    Skip-Rest 'a SQL fixup failed'
  } else {
    # install.ps1 runs without its Replace option: the older agents were removed above, or (remove_legacy
    # off) stay installed and running next to dl-agent.
    # A run of the link again on a PC whose dl-agent is already enrolled for this tenant keeps
    # that agent (and its identity) and only runs the steps, so a rerun never adds a second agent.
    $kept = Get-EnrolledAgent
    if ($kept) {
      Good ('dl-agent is already installed and enrolled for tenant ' + $Tenant + ' (agent ' + $kept + '): keeping it; only the steps run again.')
    } else {
      Say 'Running the hub installer (install.ps1 -Channel canary)...'
      $wc = New-Object Net.WebClient
      $wc.Headers.Add('Cache-Control', 'no-cache')
      $wc.Encoding = [Text.Encoding]::UTF8
      & ([scriptblock]::Create($wc.DownloadString($Hub + '/install.ps1'))) -Code $Code -Channel canary
    }
    $installed = (Test-Path $Exe) -and (Test-Path (Join-Path $Data 'identity.json')) -and [bool](Get-Service -Name $Product -ErrorAction SilentlyContinue)

    if ($installed) {
      Add-Result 'install' 'ok' $(if ($kept) { 'kept the enrolled agent' } else { '' })
      New-Item -ItemType Directory -Force -Path $BenchDir | Out-Null
      foreach ($n in $SqlDatabases) { Invoke-SqlAdd $n }
      foreach ($s in $Steps) { Invoke-Step $s }
      Restart-Agent
      Invoke-Selftest
    } else {
      Fail 'dl-agent is not installed and enrolled (see the installer output above): the steps are skipped.'
      Add-Result 'install' 'FAILED' 'see the installer output'
      Skip-Rest 'not installed'
    }
  }
}

$me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Write-Host '[bench] Run Windows PowerShell as Administrator (right-click > Run as administrator), then paste the line again.' -ForegroundColor Red
  return
}
try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 }
catch { Write-Host '[bench] TLS 1.2 is not available: install .NET Framework 4.5 or newer if a download fails.' -ForegroundColor Yellow }

New-Item -ItemType Directory -Force -Path $Data | Out-Null
$St.Log = Join-Path $Data ('bench-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
Say ('Bench ' + $Label + ': tenant ' + $Tenant + ', site ' + $Site + ', hub ' + $Hub + ', channel canary; link valid until ' + $Expires + '.')
Say ('PowerShell ' + $PSVersionTable.PSVersion + '; log ' + $St.Log + ' (secrets are never written to it).')

try {
  $go = $true
  if ($RemoveLegacy) {
    if (-not (Remove-Legacy)) {
      Fail 'An older agent could not be removed: dl-agent is not installed and the enrolment code is not spent. Fix the cause shown above and run the link again.'
      Add-Result 'install' 'skipped' 'an older agent could not be removed'
      Skip-Rest 'an older agent could not be removed'
      $go = $false
    }
  } else {
    Show-Legacy
  }
  if ($go) { Invoke-Bench }
  if (-not $RemoveLegacy) { Test-Legacy }
} catch {
  Fail ('Bench stopped: ' + $_.Exception.Message)
  Add-Result 'bench' 'FAILED' $_.Exception.Message
}

Say 'Summary:'
$table = ($St.Results | Format-Table -Property Step, Result, Note -AutoSize | Out-String)
foreach ($line in ($table -split '\r?\n')) { if ($line.Trim()) { Out-Line $line '' } }
$failed = @($St.Results | Where-Object { $_.Result -eq 'FAILED' }).Count
if ($failed -eq 0) { Good 'Bench finished: every step passed.' } else { Fail ('Bench finished with ' + $failed + ' failed step(s); the log is ' + $St.Log) }
} $SqlConnection
"####;
