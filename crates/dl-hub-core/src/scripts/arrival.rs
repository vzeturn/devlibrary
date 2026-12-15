//! RT-3590: the `arrival.ts` `Get-ArrivalLegacySql` body, byte for byte from the TS it replaces.

pub const TEXT: &str = r#####"
# The SQL Server connection of the old MM-Arrival agent (its appsettings.Production.json, also in the
# folder remove_legacy renamed), server part only with its authentication, or ''.
function Get-ArrivalLegacySql {
  $roots = @($env:ProgramW6432, $env:ProgramFiles, [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) | Where-Object { $_ } | Select-Object -Unique
  $dirs = @()
  foreach ($root in $roots) {
    $dirs += (Join-Path $root 'MM-Arrival Agent')
    $dirs += @(Get-ChildItem -Path $root -Filter 'MM-Arrival Agent.bench-old-*' -ErrorAction SilentlyContinue | Where-Object { $_.PSIsContainer } | Sort-Object Name -Descending | ForEach-Object { $_.FullName })
  }
  foreach ($d in $dirs) {
    $f = Join-Path $d 'appsettings.Production.json'
    if (-not (Test-Path -LiteralPath $f)) { continue }
    try {
      $m = [regex]::Match([IO.File]::ReadAllText($f), '"PmsConnectionString"\s*:\s*"((?:[^"\\]|\\.)*)"')
      if (-not $m.Success) { continue }
      $b = New-Object Data.SqlClient.SqlConnectionStringBuilder ([regex]::Unescape($m.Groups[1].Value))
      if (-not $b.DataSource) { continue }
      Add-Secret $b.Password
      [void]$b.Remove('Initial Catalog')
      $St.SqlFrom = 'The old Check-In agent used this SQL Server connection (' + $f + ')'
      return ($b.ConnectionString + ';')
    } catch { Warn ('The old Check-In agent settings could not be read (' + $_.Exception.Message + '): ' + $f) }
  }
  return ''
}
"#####;
