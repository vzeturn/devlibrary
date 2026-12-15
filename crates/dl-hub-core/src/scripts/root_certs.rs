//! RT-3590: the `rootCerts.ts` block (`__ROOT_CERTS__` = the certificate rows), byte for byte from the TS it replaces.

pub const TEXT: &str = r#####"# -- root certificates (RT-2454): ISRG Root X1/X2 for the clouds on NT 6.1 (Windows 7 / Server 2008 R2).
#    Added to LocalMachine\Root only when absent (idempotent), each pinned by its SHA-256.
$RootCerts = @(
__ROOT_CERTS__
)

# The machine's trusted root store, open for writing.
function Open-RootStore {
  $s = New-Object System.Security.Cryptography.X509Certificates.X509Store -ArgumentList 'Root', 'LocalMachine'
  $s.Open('ReadWrite')
  return ,$s
}

# NT before 6.2: add the roots the clouds chain to when they are absent; one line either way.
function Confirm-RootCerts([Version]$osVersion) {
  if ($osVersion.Major -gt 6 -or ($osVersion.Major -eq 6 -and $osVersion.Minor -ge 2)) { return }
  $parts = @()
  $store = $null
  try {
    $store = Open-RootStore
    foreach ($r in $RootCerts) {
      $bytes = [Convert]::FromBase64String($r.Der)
      $sha = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($bytes) | ForEach-Object { $_.ToString('X2') })
      if ($sha -ne $r.Sha256) { $parts += ($r.Name + ' NOT added (SHA-256 mismatch)'); continue }
      $c = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2 -ArgumentList (,$bytes)
      if (@($store.Certificates.Find('FindByThumbprint', $c.Thumbprint, $false)).Count -gt 0) { $parts += ($r.Name + ' already there') }
      else { $store.Add($c); $parts += ($r.Name + ' added') }
    }
    Say ('Root certificates for the clouds: ' + ($parts -join ', ') + '.')
  } catch {
    Warn ('Cannot add the root certificates for the clouds (' + $_.Exception.Message + '); the agent tries again when it starts.')
  } finally {
    if ($store) { $store.Close() }
  }
}
"#####;
