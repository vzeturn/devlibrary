<#
.SYNOPSIS
  Step 2 for a hotel that already ran MM-Arrival (SML Check-in Online) on its own IIS server: copies what was set up
  there to the hotel's tenant in the cloud. A NEW hotel does not need this script - the agent installer is enough.

.DESCRIPTION
  Run on the OLD IIS server, in an elevated PowerShell, after the agent is installed (step 1).
  Reads, and never changes, the old installation:
    - dbo.SmlConfig     branding, registration card, welcome pack, guest fields, check-in options, feature flags,
                        concierge contact, admin PIN
    - e-mail account    (dbo.RDGetEmailConfig: provider, sender, SMTP / SendGrid / OAuth)
    - check-out switch  (checkoutsettings.json)
    - clerk profiles    (dbo.SmlClerkProfile: title, display name, signature)
    - uploaded files    wwwroot\Images\Logo, wwwroot\Images\Outlet, wwwroot\Welcome, wwwroot\Signatures\clerk
  and sends them over HTTPS to the cloud with the migration token from the platform console (valid 24 hours, for
  one hotel). Safe to run again: the same values are written again.

  Not copied: the super-admin IP allow-list (it holds LAN addresses), guest data and check-in history (those stay
  in the PMS, which the agent reads), and the old server's own secrets.

  The site folder and the database connection are found automatically (IIS sites, then the registry / appsettings
  of the old installation); pass -SitePath / -ConnectionString when they are not.

.EXAMPLE
  # One-liner shown in the platform console (token filled in):
  & ([scriptblock]::Create((irm https://arrival.pms.id.vn/agent/migrate-iis.ps1))) -MigrationToken <token>

.EXAMPLE
  # See what would be sent, without sending anything:
  & ([scriptblock]::Create((irm https://arrival.pms.id.vn/agent/migrate-iis.ps1))) -MigrationToken <token> -DryRun

.EXAMPLE
  .\Migrate-Iis.ps1 -MigrationToken <token> -SitePath D:\iis\MM-Arrival `
     -ConnectionString "Server=.;Database=SMILE_FO;Integrated Security=true"

.EXAMPLE
  # Run by an agent (dl-agent, RT-1933): no prompt ever, the token and connection string in environment variables, an
  # exit code, and one JSON line at the end (MM_MIGRATION_RESULT=...) that the caller can read.
  $env:MM_MIGRATION_TOKEN = '<token>'; $env:MM_MIGRATION_CONNECTION_STRING = '<sql connection string>'
  .\Migrate-Iis.ps1 -NonInteractive -SitePath D:\iis\MM-Arrival [-DryRun]

.NOTES
  Exit codes (-NonInteractive; interactive runs throw as before):
    0 done (or dry run)        2 token or argument missing      3 old site folder not found
    4 database not reachable   5 nothing to migrate             6 cloud refused or failed      1 anything else
  The result line carries counts and file/setting names only: never the token, the connection string, passwords,
  e-mail addresses or guest data.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^https://|^http://(localhost|127\.0\.0\.1)')] [string] $CloudUrl = 'https://arrival.pms.id.vn',
    [string] $MigrationToken = $env:MM_MIGRATION_TOKEN,
    # Folder of the old IIS site (the one holding wwwroot). Found through IIS when omitted.
    [string] $SitePath,
    # SQL Server connection string of the old installation (the PMS database). Found in its config when omitted.
    [string] $ConnectionString = $env:MM_MIGRATION_CONNECTION_STRING,
    # List what would be sent and stop.
    [switch] $DryRun,
    # Settings only: leave the images and attachments out.
    [switch] $SkipFiles,
    # Never ask a question: a missing answer is an error with its own exit code. Prints the JSON result line at the end.
    [switch] $NonInteractive
)
$ErrorActionPreference = 'Stop'
$onWindows = [Environment]::OSVersion.Platform -eq 'Win32NT'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { Write-Verbose "TLS 1.2 could not be forced: $($_.Exception.Message)" }

$SettingKeys = @('branding.hotel', 'branding.regcard', 'branding.welcome', 'branding.guestFields', 'branding.checkin',
    'app.featureFlags', 'app.conciergeContact', 'admin.pin')
# wwwroot sub-folder -> extensions the cloud accepts there (anything else is listed as left out).
$FileFolders = [ordered]@{
    'Images/Logo'      = @('.png', '.jpg', '.jpeg', '.ico', '.webp')
    'Images/Outlet'    = @('.png', '.jpg', '.jpeg', '.webp')
    'Welcome'          = @('.pdf', '.png', '.jpg', '.jpeg')
    'Signatures/clerk' = @('.png')
}
$MaxFileBytes = 10MB
$RegistryKeys = @('SOFTWARE\MM-Arrival', 'SOFTWARE\SMILE-APP', 'SOFTWARE\WOW6432Node\MM-Arrival')

# What the caller (RT through dl-agent) reads: counts and names only, never a secret or guest data.
$Summary = [ordered]@{ schema = 1; status = 'failed'; exitCode = 1; dryRun = [bool] $DryRun; counts = [ordered]@{}; leftOut = @(); error = $null }

function Stop-Migration([int] $code, [string] $message) {
    $ex = New-Object System.Exception $message
    $ex.Data['MigCode'] = $code
    throw $ex
}
function Read-Answer([string] $prompt, [int] $code) {
    if ($NonInteractive) { Stop-Migration $code "$prompt (no answer: -NonInteractive)" }
    return Read-Host $prompt
}
# Removes anything secret-looking from text that is shown or put in the result line.
function Hide-Secrets([string] $text) {
    if (-not $text) { return $text }
    foreach ($secret in @($MigrationToken, $ConnectionString)) {
        if ($secret -and $secret.Length -ge 6) { $text = $text.Replace($secret, '***') }
    }
    $text = [regex]::Replace($text, '(?i)\b(password|pwd|user id|uid|apikey|secret)\s*=\s*[^;]*', '$1=***')
    return [regex]::Replace($text, '[\w.+-]+@[\w-]+\.[\w.-]+', '***@***')
}

function Write-Step([string] $text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Write-Note([string] $text) { Write-Host "    $text" -ForegroundColor Yellow }

function Test-ArrivalSite([string] $path) {
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Container)) { return $false }
    if (-not (Test-Path -LiteralPath (Join-Path $path 'wwwroot') -PathType Container)) { return $false }
    foreach ($marker in @('MM.Arrival.Web.dll', 'checkoutsettings.json', 'wwwroot\dist\portal', 'wwwroot\Images\Logo')) {
        if (Test-Path -LiteralPath (Join-Path $path $marker)) { return $true }
    }
    return $false
}
function Find-ArrivalSites {
    $found = New-Object System.Collections.Generic.List[string]
    if ($onWindows) {
        try {
            Import-Module WebAdministration -ErrorAction Stop
            $paths = @(Get-Website | ForEach-Object { $_.physicalPath }) + @(Get-WebApplication | ForEach-Object { $_.PhysicalPath })
            foreach ($p in $paths) {
                $full = [Environment]::ExpandEnvironmentVariables([string] $p)
                if ((Test-ArrivalSite $full) -and -not $found.Contains($full)) { $found.Add($full) }
            }
        } catch { Write-Note "IIS could not be queried ($($_.Exception.Message)); trying the usual folders." }
        foreach ($p in @('C:\inetpub\sml-app', 'D:\iis\MM-Arrival', 'C:\inetpub\MM-Arrival', 'C:\inetpub\wwwroot\MM-Arrival')) {
            if ((Test-ArrivalSite $p) -and -not $found.Contains($p)) { $found.Add($p) }
        }
    }
    return , $found
}
function Write-Result {
    if (-not $NonInteractive) { return }
    Write-Output ('MM_MIGRATION_RESULT=' + ($Summary | ConvertTo-Json -Depth 4 -Compress))
}

try {
if ($SitePath) {
    if (-not (Test-Path -LiteralPath (Join-Path $SitePath 'wwwroot') -PathType Container)) { Stop-Migration 3 "-SitePath '$SitePath' has no wwwroot folder: pass the folder of the old IIS site." }
} else {
    Write-Step 'Looking for the old IIS site'
    $sites = Find-ArrivalSites
    if ($sites.Count -eq 1) { $SitePath = $sites[0] }
    elseif ($sites.Count -gt 1) {
        for ($i = 0; $i -lt $sites.Count; $i++) { Write-Host ("    [{0}] {1}" -f ($i + 1), $sites[$i]) }
        do { $pick = Read-Answer "Several sites found. Which one (1-$($sites.Count))" 3 } until ($pick -match '^\d+$' -and [int] $pick -ge 1 -and [int] $pick -le $sites.Count)
        $SitePath = $sites[[int] $pick - 1]
    } else {
        do { $SitePath = Read-Answer 'Old site not found. Folder of the old IIS site (the one holding wwwroot)' 3 } until ($SitePath -and (Test-Path -LiteralPath (Join-Path $SitePath 'wwwroot') -PathType Container))
    }
}
$SitePath = (Resolve-Path -LiteralPath $SitePath).Path
$WebRoot = Join-Path $SitePath 'wwwroot'
Write-Host "    Site folder: $SitePath"

# ── 2. Database connection of the old installation ──────────────────────────────────────────────────────────────
# Newer installs keep it DPAPI-sealed (machine scope) in the registry; older ones in appsettings*.json or web.config.
function Get-RegistryConnection {
    if (-not $onWindows) { return $null }
    try { Add-Type -AssemblyName System.Security } catch { Write-Verbose $_.Exception.Message }
    $entropy = [Text.Encoding]::UTF8.GetBytes('SMILE-ARRIVAL/v1')
    foreach ($sub in $RegistryKeys) {
        try {
            $blob = (Get-ItemProperty -LiteralPath "HKLM:\$sub" -Name ConnectionString -ErrorAction Stop).ConnectionString
            if ($blob -is [byte[]]) {
                $plain = [Security.Cryptography.ProtectedData]::Unprotect($blob, $entropy, [Security.Cryptography.DataProtectionScope]::LocalMachine)
                $cs = [Text.Encoding]::UTF8.GetString($plain)
                if ($cs) { return $cs }
            }
        } catch { Write-Verbose "HKLM\$sub : $($_.Exception.Message)" }
    }
    return $null
}
function Get-FileConnection {
    foreach ($name in @('appsettings.Production.json', 'appsettings.json')) {
        $file = Join-Path $SitePath $name
        if (-not (Test-Path -LiteralPath $file)) { continue }
        try {
            $json = [IO.File]::ReadAllText($file) | ConvertFrom-Json
            if ($json.ConnectionStrings) {
                foreach ($p in $json.ConnectionStrings.PSObject.Properties) { if ($p.Value) { return [string] $p.Value } }
            }
        } catch { Write-Note "$name could not be read: $($_.Exception.Message)" }
    }
    $webConfig = Join-Path $SitePath 'web.config'
    if (Test-Path -LiteralPath $webConfig) {
        try {
            $node = ([xml] [IO.File]::ReadAllText($webConfig)).SelectNodes('//environmentVariable') | Where-Object { $_.name -like 'ConnectionStrings__*' -and $_.value } | Select-Object -First 1
            if ($node) { return [string] $node.value }
        } catch { Write-Note "web.config could not be read: $($_.Exception.Message)" }
    }
    return $null
}
# Opens the connection. Drops keywords this PowerShell's SQL client does not know (written for a newer driver) and
# falls back to Encrypt=False for an old SQL Server without TLS 1.2. Returns the open connection, or $null.
function Open-Sql([string] $cs) {
    $encryptFallback = $false
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        try {
            $c = New-Object System.Data.SqlClient.SqlConnection $cs
            $c.Open()
            return $c
        } catch {
            $msg = $_.Exception.GetBaseException().Message
            $m = [regex]::Match($msg, "(?i)Keyword not supported: '([^']+)'")
            if ($m.Success) {
                $cs = (($cs -split ';') | Where-Object { $_ -and ($_ -split '=')[0].Trim() -ne $m.Groups[1].Value }) -join ';'
                continue
            }
            if (-not $encryptFallback -and $msg -match '(?i)pre-login handshake|common algorithm|SSL Provider|\bTLS\b|\bSSL\b|certificate') {
                $encryptFallback = $true
                $cs = $cs.TrimEnd(';') + ';Encrypt=False;TrustServerCertificate=True'
                continue
            }
            Write-Note (Hide-Secrets $msg)
            return $null
        }
    }
    return $null
}
function Read-SqlAccount {
    $srv = Read-Answer 'SQL Server (IP or name; host\instance, host,port accepted) [.]' 4; if (-not $srv) { $srv = '.' }
    $db = Read-Answer 'Database [SMILE_FO]' 4; if (-not $db) { $db = 'SMILE_FO' }
    $usr = Read-Answer 'SQL user (empty = Windows sign-in)' 4
    if (-not $usr) { return "Server=$srv;Database=$db;Integrated Security=true;TrustServerCertificate=true" }
    $sec = Read-Host 'Password' -AsSecureString
    $plainPwd = [Runtime.InteropServices.Marshal]::PtrToStringBSTR([Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec))
    return "Server=$srv;Database=$db;User Id=$usr;Password=$plainPwd;TrustServerCertificate=true"
}
Write-Step 'Connecting to the database of the old installation'
$sql = $null
$candidates = @()
if ($ConnectionString) { $candidates += @{ From = '-ConnectionString'; Value = $ConnectionString } }
else {
    $reg = Get-RegistryConnection; if ($reg) { $candidates += @{ From = 'registry'; Value = $reg } }
    $file = Get-FileConnection; if ($file) { $candidates += @{ From = 'site configuration'; Value = $file } }
}
foreach ($c in $candidates) {
    $sql = Open-Sql $c.Value
    if ($sql) { Write-Host "    Connected ($($c.From)): $($sql.DataSource) / $($sql.Database)"; break }
}
while (-not $sql) {
    if ($NonInteractive) { Stop-Migration 4 'Cannot connect to the database of the old installation (no working connection string; pass -ConnectionString or MM_MIGRATION_CONNECTION_STRING).' }
    if ($ConnectionString -and $PSBoundParameters.ContainsKey('ConnectionString') -and -not [Environment]::UserInteractive) { Stop-Migration 4 'Cannot connect with -ConnectionString.' }
    Write-Host '==> No working connection found. Enter the SQL Server of the old installation (Ctrl+C to abort)'
    $sql = Open-Sql (Read-SqlAccount)
    if ($sql) { Write-Host "    Connected: $($sql.DataSource) / $($sql.Database)" }
}

function Invoke-Query([string] $text) {
    $cmd = $sql.CreateCommand(); $cmd.CommandText = $text; $cmd.CommandTimeout = 60
    $table = New-Object System.Data.DataTable
    $reader = $cmd.ExecuteReader()
    try { $table.Load($reader) } finally { $reader.Dispose() }
    return , $table
}
function Test-DbObject([string] $name) {
    return (Invoke-Query "SELECT CASE WHEN OBJECT_ID('dbo.$name') IS NULL THEN 0 ELSE 1 END AS Found").Rows[0].Found -eq 1
}
function Get-Value($row, [string] $column) {
    if (-not $row.Table.Columns.Contains($column)) { return $null }
    $v = $row[$column]
    if ($v -is [DBNull]) { return $null }
    return $v
}

# ── 3. Read what was set up ─────────────────────────────────────────────────────────────────────────────────────
Write-Step 'Reading the old configuration'
$leftOut = New-Object System.Collections.Generic.List[string]
$settings = @()
try {
    if (Test-DbObject 'SmlConfig') {
        foreach ($row in (Invoke-Query 'SELECT ConfigKey, ConfigValue FROM dbo.SmlConfig').Rows) {
            $key = [string] $row.ConfigKey
            $value = Get-Value $row 'ConfigValue'
            if ($SettingKeys -cnotcontains $key) { continue }
            if ([string]::IsNullOrWhiteSpace([string] $value)) { continue }
            $settings += @{ key = $key; value = [string] $value }
        }
    } else { Write-Note 'dbo.SmlConfig does not exist in this database: no settings to copy (is this the right database?).' }

    $email = $null
    if (Test-DbObject 'RDGetEmailConfig') {
        $rows = (Invoke-Query 'EXEC dbo.RDGetEmailConfig').Rows
        if ($rows.Count -gt 0) {
            $email = @{}
            foreach ($col in @('Provider', 'FromEmail', 'FromName', 'SendGridApiKey', 'SmtpHost', 'SmtpPort', 'SmtpUser', 'SmtpPassword', 'SmtpUseSsl', 'OAuthClientId', 'OAuthClientSecret', 'OAuthTenantId')) {
                $v = Get-Value $rows[0] $col
                if ($null -ne $v -and "$v" -ne '') { $email[$col] = $v }
            }
            if (-not ($email.ContainsKey('FromEmail') -or $email.ContainsKey('SmtpHost') -or $email.ContainsKey('SendGridApiKey') -or $email.ContainsKey('OAuthClientId'))) { $email = $null }
        }
    }

    $clerkProfiles = @()
    if (Test-DbObject 'SmlClerkProfile') {
        foreach ($row in (Invoke-Query 'SELECT ClerkId, Title, DisplayName, SignaturePath FROM dbo.SmlClerkProfile').Rows) {
            $clerkProfiles += @{ clerkId = [int] $row.ClerkId; title = Get-Value $row 'Title'; displayName = Get-Value $row 'DisplayName'; signaturePath = Get-Value $row 'SignaturePath' }
        }
    }
} finally { $sql.Dispose() }

$checkout = $null
$checkoutFile = Join-Path $SitePath 'checkoutsettings.json'
if (Test-Path -LiteralPath $checkoutFile) {
    try {
        $parsed = [IO.File]::ReadAllText($checkoutFile) | ConvertFrom-Json
        $flag = $parsed.PSObject.Properties | Where-Object { $_.Name -ieq 'EnableCheckout' } | Select-Object -First 1
        if ($flag) { $checkout = @{ enableCheckout = [bool] $flag.Value } }
    } catch { $leftOut.Add("checkoutsettings.json: $($_.Exception.Message)") }
}

$files = @()
if (-not $SkipFiles) {
    foreach ($folder in $FileFolders.Keys) {
        $dir = Join-Path $WebRoot ($folder -replace '/', [IO.Path]::DirectorySeparatorChar)
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        foreach ($f in (Get-ChildItem -LiteralPath $dir -File)) {
            if ($f.Name -like '.*' -or $f.Extension -ieq '.tmp') { continue }
            $reason = $null
            if ($FileFolders[$folder] -notcontains $f.Extension.ToLowerInvariant()) { $reason = "file type '$($f.Extension)' is not copied" }
            elseif ($f.Name -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$') { $reason = 'file name has characters the cloud does not accept' }
            elseif ($f.Length -eq 0 -or $f.Length -gt $MaxFileBytes) { $reason = 'empty or larger than 10 MB' }
            if ($reason) { $leftOut.Add("$folder/$($f.Name): $reason"); continue }
            $files += @{ Folder = $folder; Name = $f.Name; Path = $f.FullName; Length = $f.Length }
        }
    }
}

Write-Host ''
Write-Host "    Settings      : $($settings.Count)  $((($settings | ForEach-Object { $_.key }) -join ', '))"
Write-Host "    E-mail account: $(if ($email) { "configured ($($email['Provider']))" } else { 'not configured' })"
Write-Host "    Check-out     : $(if ($checkout) { $checkout.enableCheckout } else { 'no checkoutsettings.json' })"
Write-Host "    Clerk profiles: $($clerkProfiles.Count)"
Write-Host "    Files         : $($files.Count)  ($([math]::Round((($files | ForEach-Object { $_.Length } | Measure-Object -Sum).Sum / 1MB), 1)) MB)"
foreach ($f in $files) { Write-Host "                    $($f.Folder)/$($f.Name)" }
$Summary.counts = [ordered]@{ settings = $settings.Count; email = [bool] $email; checkout = [bool] $checkout; clerkProfiles = $clerkProfiles.Count
    files = $files.Count; filesBytes = [long] (($files | ForEach-Object { $_.Length } | Measure-Object -Sum).Sum); settingsSent = 0; filesSent = 0 }
if ($settings.Count -eq 0 -and -not $email -and -not $checkout -and $clerkProfiles.Count -eq 0 -and $files.Count -eq 0) {
    Stop-Migration 5 'Nothing to migrate was found. Check -SitePath and -ConnectionString (the database must be the one the old site used).'
}
if ($DryRun) {
    foreach ($l in $leftOut) { Write-Note "left out: $l" }
    Write-Step 'Dry run: nothing was sent.'
    $Summary.status = 'dry_run'; $Summary.exitCode = 0; $Summary.leftOut = @($leftOut | ForEach-Object { Hide-Secrets $_ } | Select-Object -First 50)
    Write-Result
    return
}

# ── 4. Send to the cloud ────────────────────────────────────────────────────────────────────────────────────────
if (-not $MigrationToken) { $MigrationToken = Read-Answer 'Migration token (platform console > hotel > Agents > Migrate from IIS)' 2 }
if (-not $MigrationToken) { Stop-Migration 2 'A migration token is required.' }
$endpoint = $CloudUrl.TrimEnd('/') + '/api/platform/migration/import'

function Send-Import([string] $json, [string] $what) {
    try {
        return Invoke-RestMethod -Method Post -Uri $endpoint -Headers @{ 'X-Migration-Token' = $MigrationToken.Trim() } `
            -ContentType 'application/json; charset=utf-8' -Body ([Text.Encoding]::UTF8.GetBytes($json)) -TimeoutSec 300
    } catch {
        $status = $null
        if ($_.Exception.Response) { $status = [int] $_.Exception.Response.StatusCode }
        if ($status -eq 401) { Stop-Migration 6 'The cloud refused the migration token (wrong, expired after 24 hours, or the hotel is not active). Create a new one in the platform console.' }
        if ($status -eq 404) { Stop-Migration 6 "The cloud at $CloudUrl has no migration endpoint: -CloudUrl must be the platform console address." }
        Stop-Migration 6 "Sending $what failed$(if ($status) { " (HTTP $status)" }): $($_.Exception.Message)"
    }
}

Write-Step "Sending to $CloudUrl"
$body = @{ settings = @($settings); clerkProfiles = @($clerkProfiles) }
if ($email) { $body.email = $email }
if ($checkout) { $body.checkout = $checkout }
$result = Send-Import (ConvertTo-Json -InputObject $body -Depth 6 -Compress) 'the settings'
Write-Host "    Settings saved: $(@($result.settings).Count); e-mail: $($result.email); check-out: $($result.checkout); clerk profiles: $($result.clerkProfiles)"
foreach ($s in @($result.skipped)) { if ($s) { $leftOut.Add([string] $s) } }

$sent = 0
foreach ($f in $files) {
    # Built by hand: the name is checked above and base64 needs no escaping (ConvertTo-Json is slow on large strings).
    $b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes($f.Path))
    $json = '{"files":[{"folder":"' + $f.Folder + '","name":"' + $f.Name + '","base64":"' + $b64 + '"}]}'
    $r = Send-Import $json "$($f.Folder)/$($f.Name)"
    if (@($r.files).Count -gt 0) { $sent++; Write-Host "    sent  $($f.Folder)/$($f.Name)" }
    foreach ($s in @($r.skipped)) { if ($s) { $leftOut.Add([string] $s) } }
}

Write-Host ''
$Summary.counts.settingsSent = @($result.settings).Count; $Summary.counts.filesSent = $sent
$Summary.status = 'ok'; $Summary.exitCode = 0; $Summary.leftOut = @($leftOut | ForEach-Object { Hide-Secrets $_ } | Select-Object -First 50)
Write-Step "Done: $(@($result.settings).Count) setting(s), $sent of $($files.Count) file(s) copied to the cloud."
foreach ($l in $leftOut) { Write-Note "left out: $l" }
Write-Host '    Nothing was changed on this server; the old site keeps running until you stop it.'
Write-Host '    Next: open the hotel''s cloud address, check Settings (branding, registration card, e-mail), then switch'
Write-Host '    the guests'' link / QR code to the cloud address and stop the old IIS site.'
Write-Result
} catch {
    $code = if ($_.Exception.Data.Contains('MigCode')) { [int] $_.Exception.Data['MigCode'] } else { 1 }
    $Summary.status = 'failed'; $Summary.exitCode = $code
    $Summary.error = Hide-Secrets $_.Exception.Message
    $Summary.leftOut = @($leftOut | ForEach-Object { Hide-Secrets $_ } | Select-Object -First 50)
    if ($NonInteractive) {
        Write-Result
        # exit only when asked to: the interactive one-liner runs inside the operator's own PowerShell window
        exit $code
    }
    throw
}
