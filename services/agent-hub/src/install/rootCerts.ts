/**
 * Root certificates the pms.id.vn clouds chain to, for Windows 7 / Server 2008 R2 (NT 6.1)
 * boxes without them (RT-2454). arrival.pms.id.vn serves Let's Encrypt (YE1 -> Root YE ->
 * ISRG Root X2, cross-signed by ISRG Root X1); NT 6.1 without automatic root updates trusts
 * neither, so the agent's SChannel client reports "TLS certificate is not trusted". The hub
 * (agent.pms.id.vn) chains to GlobalSign Root CA, which these boxes already trust.
 *
 * The block is PowerShell 2.0 safe (no backticks, no `${}`, ASCII) and spliced into both
 * installers. Each certificate is embedded as base64 DER and pinned by its SHA-256 fingerprint;
 * the same two DER files ship in the agent (crates/dl-agent/roots), which adds them itself.
 */

/** One embedded root certificate. */
export interface RootCert {
  readonly name: string;
  /** SHA-256 fingerprint of the DER bytes, uppercase hex. */
  readonly sha256: string;
  /** SHA-1 thumbprint (what certlm.msc shows), uppercase hex. */
  readonly sha1: string;
  /** DER bytes, base64. */
  readonly der: string;
}

export const ROOT_CERTS: readonly RootCert[] = [
  {
    name: 'ISRG Root X1',
    sha256: '96BCEC06264976F37460779ACF28C5A7CFE8A3C0AAE11A8FFCEE05C0BDDF08C6',
    sha1: 'CABD2A79A1076A31F21D253635CB039D4329A5E8',
    der: 'MIIFazCCA1OgAwIBAgIRAIIQz7DSQONZRGPgu2OCiwAwDQYJKoZIhvcNAQELBQAwTzELMAkGA1UEBhMCVVMxKTAnBgNVBAoTIEludGVybmV0IFNlY3VyaXR5IFJlc2VhcmNoIEdyb3VwMRUwEwYDVQQDEwxJU1JHIFJvb3QgWDEwHhcNMTUwNjA0MTEwNDM4WhcNMzUwNjA0MTEwNDM4WjBPMQswCQYDVQQGEwJVUzEpMCcGA1UEChMgSW50ZXJuZXQgU2VjdXJpdHkgUmVzZWFyY2ggR3JvdXAxFTATBgNVBAMTDElTUkcgUm9vdCBYMTCCAiIwDQYJKoZIhvcNAQEBBQADggIPADCCAgoCggIBAK3oJHP0FDfzm54rVygch77ct984kIxuPOZXoHj3dcKi/vVqbvYATyjb3miGbESTtrFj/RQSa78f0uoxmyF+0TM8ukj13Xnfs7j/EvEhmkvBioZxaUpmZmyPfjxwv60pIgbz5MDmgK7iS4+3mX6UA5/TR5d8mUgjU+g4rk8Kb4Mu0UlXjIB0ttov0DiNewNwIRt18jA8+o+u3dpjq+sWT8KOEUt+zwvo/7V3LvSye0rgTBIlDHCNAymg4VMk7BPZ7hm/ELNKjD+Jo2FR3qyHB5T0Y3HsLuJvW5iB4YlcNHlsdu87kGJ55tukmi8mxdAQ4Q7e2RCOFvu396j3x+UCB5iPNgiV5+I3lg02dZ77DnKxHZu8A/lJBdiB3QW0KtZB6awBdpUKD9jf1b0SHzUvKBds0pjBqAlkd25HN7rOrFleaJ1/ctaJxQZBKT5ZPt0m9STJEadao0xAH0ahmbWnOlFuhjuefXKnEgV4We0+UXgVCwOPjdAvBbI+e0ocS3MFEvzG6uBQE3xDk3SzynTnjh8BCNAw1FtxNrQHusEwMFxIt4I7mKZ9YIqioymCzLq9gwQbooMDQaHWBfEbwrbwqHyGO0aoSCqI3Haadr8faqU9GY/rOPNk3sgrDQoo//fb4hVC1CLQJ13hef4Y53CIrU7m2Ys6xt0nUW7/vGT1M0NPAgMBAAGjQjBAMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBR5tFnme7bl5AFzgAiIyBpY9umbbjANBgkqhkiG9w0BAQsFAAOCAgEAVR9YqbyyqFDQDLHYGmkgJykIrGF1XIpu+ILlaS/V9lZLubhzEFnTIZd+50xx+7LSYK05qAvqFyFWhfFQDlnrzuBZ6brJFe+GnY+EgPbk6ZGQ3BebYhtF8GaV0nxvwuo77x/Py9auJ/GpsMiu/X1+mvoiBOv/2X/qkSsisRcOj/KKNFtY2PwByVS5uCbMiogziUwthDyC3+6WVwW6LLv3xLfHTjuCvjHIInNzktHCgKQ5ORAzI4JMPJ+GslWYHb4phowim57iaztXOoJwTdwJx4nLCgdNbOhdjsnvzqvHu7UrTkXWStAmzOVyyghqpZXjFaH3pO3JLF+l+/+sKAIuvtd7u+Nxe5AW0wdeRlN8NwdCjNPElpzVmbUq4JUagEiuTDkHzsxHpFKVK7q4+63SM1N95R1NbdWhscdCb+ZAJzVcoyi3B43njTOQ5yOf+1CceWxG1bQVs5ZufpsMljq4Ui0/1lvh+wjChP4kqKOJ2qxq4RgqsahDYVvTH9w7jXbyLeiNdd8XM2w9U/t7y0Ff/9yi0GE44Za4rF2LN9d11TPAmRGunUHBcnWEvgJBQl9nJEiU0Zsnvgc/ubhPgXRR4Xq37Z0j4r7g1SgEEzwxA57demyPxgcYxn/eR44/KJ4EBs+lVDR3veyJm+kXQ99b21/+jh5Xos1AnX5iItreGCc=',
  },
  {
    name: 'ISRG Root X2',
    sha256: '69729B8E15A86EFC177A57AFB7171DFC64ADD28C2FCA8CF1507E34453CCB1470',
    sha1: 'BDB1B93CD5978D45C6261455F8DB95C75AD153AF',
    der: 'MIICGzCCAaGgAwIBAgIQQdKd0XLq7qeAwSxs6S+HUjAKBggqhkjOPQQDAzBPMQswCQYDVQQGEwJVUzEpMCcGA1UEChMgSW50ZXJuZXQgU2VjdXJpdHkgUmVzZWFyY2ggR3JvdXAxFTATBgNVBAMTDElTUkcgUm9vdCBYMjAeFw0yMDA5MDQwMDAwMDBaFw00MDA5MTcxNjAwMDBaME8xCzAJBgNVBAYTAlVTMSkwJwYDVQQKEyBJbnRlcm5ldCBTZWN1cml0eSBSZXNlYXJjaCBHcm91cDEVMBMGA1UEAxMMSVNSRyBSb290IFgyMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEzZvVn4CDCuwJSvMWSj5cz3es3mcFDR0HttwW+1qLFNvicWDEukWVEYmO6gbf9yoWHKS5xcUy4APgHoIYOIvXRdgKam7mAHf7AlF9ItgKbppbd9/w+kHsOdx1ymgHDB/qo0IwQDAOBgNVHQ8BAf8EBAMCAQYwDwYDVR0TAQH/BAUwAwEB/zAdBgNVHQ4EFgQUfEKWrt5LSDv6kviejM9ti6lyN5UwCgYIKoZIzj0EAwMDaAAwZQIwe3lORlCEwkSHRhtFcP9Ymd70/aTSVaYgLXTWNLxBo1BfASdWtL4ndQavEi51mI38AjEAi/V3bNTIZargCyzuFJ0nN6T5U6VR5CmD1/iQMVtCnwr1/q4AaOeMSQ+2b1tbFfLn',
  },
];

const BLOCK = String.raw`# -- root certificates (RT-2454): ISRG Root X1/X2 for the clouds on NT 6.1 (Windows 7 / Server 2008 R2).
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
`;

/** The PowerShell block: `$RootCerts`, `Open-RootStore` and `Confirm-RootCerts`. */
export function rootCertsBlock(certs: readonly RootCert[] = ROOT_CERTS): string {
  const rows = certs
    .map((c) => "  @{ Name = '" + c.name + "'; Sha256 = '" + c.sha256 + "'; Der = '" + c.der + "' }")
    .join(',\n');
  return BLOCK.split('__ROOT_CERTS__').join(rows);
}
