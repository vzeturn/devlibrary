//! The inbound rule for HTTPS: TCP 443 from private ranges only, never `Any`.

use std::net::Ipv4Addr;

/// The rule's name; applying it again replaces it.
pub const RULE_NAME: &str = "AzoloPdaEdge443";

/// RFC 1918.
pub const PRIVATE_RANGES: [&str; 3] = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"];

/// True for `a.b.c.d/n` lying wholly inside one private range.
pub(super) fn is_private_range(cidr: &str) -> bool {
    let Some((address, bits)) = cidr.split_once('/') else {
        return false;
    };
    let (Ok(address), Ok(bits)) = (address.parse::<Ipv4Addr>(), bits.parse::<u8>()) else {
        return false;
    };
    let [a, b, ..] = address.octets();
    let least = match (a, b) {
        (10, _) => 8,
        (172, 16..=31) => 12,
        (192, 168) => 16,
        _ => return false,
    };
    (least..=32).contains(&bits)
}

/// The PowerShell that installs the rule. `ranges` must have passed [`is_private_range`].
pub(super) fn rule_script(ranges: &[String]) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         Remove-NetFirewallRule -Name '{RULE_NAME}' -ErrorAction SilentlyContinue; \
         New-NetFirewallRule -Name '{RULE_NAME}' \
         -DisplayName 'Azolo PDA Order (HTTPS 443, LAN only)' \
         -Direction Inbound -Action Allow -Protocol TCP -LocalPort 443 \
         -RemoteAddress {} | Out-Null",
        ranges.join(",")
    )
}

/// Runs the rule script.
pub trait Firewall: Send + Sync {
    /// Executes `script`.
    fn apply(&self, script: &str) -> Result<(), String>;
}

/// Windows PowerShell.
#[derive(Debug, Default)]
pub struct PowershellFirewall;

impl Firewall for PowershellFirewall {
    fn apply(&self, script: &str) -> Result<(), String> {
        super::super::real::powershell(script).map(|_| ())
    }
}
