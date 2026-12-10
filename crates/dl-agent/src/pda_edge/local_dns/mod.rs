//! Local DNS probe (ADR 0015 D3.5): does the site's LAN resolver answer
//! `<site>.lan.azolo.vn` with this host's LAN IP, so PDAs still find the server
//! while the internet is down?
//!
//! Opt-in supervised module `pda_edge`. The result reaches the hub as the
//! heartbeat module detail, the metric `local_dns` and, on every change, a
//! problem report. A missing record never marks the module degraded: a router
//! setting must not roll back an agent update.

mod system;
mod wire;

#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use dl_json::{Map, Value};

use super::code;
use crate::Error;
use crate::report::Severity;
use crate::supervisor::{Factory, Module, ModuleContext};

pub use system::SystemResolver;

const MODULE: &str = "pda_edge";
const DOMAIN: &str = "lan.azolo.vn";
const METRIC: &str = "local_dns";
const EVERY: Duration = Duration::from_secs(300);

/// What to probe, from `modules.pda_edge`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `<site>.lan.azolo.vn`.
    pub name: String,
    /// The address the name must resolve to.
    pub lan_ip: Ipv4Addr,
    /// Ask this server instead of the ones the host was given.
    pub resolver: Option<Ipv4Addr>,
}

impl Settings {
    /// Reads `site`, `lan_ip` and the optional `resolver`. `Ok(None)` while
    /// `site` or `lan_ip` is unset; `Err` names the key that cannot be used.
    pub fn from_config(section: &Value) -> Result<Option<Settings>, String> {
        let text = |key: &str| match section.get(key) {
            None => Ok(None),
            Some(v) if v.is_null() => Ok(None),
            Some(v) => match v.as_str() {
                Some(s) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
                None => Err(format!("{key} must be a string")),
            },
        };
        let (Some(site), Some(lan_ip)) = (text("site")?, text("lan_ip")?) else {
            return Ok(None);
        };
        let label = site.len() <= 63
            && !site.starts_with('-')
            && !site.ends_with('-')
            && site.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !label {
            return Err("site must be one DNS label (letters, digits, '-')".into());
        }
        let ip = |key: &str, s: &str| {
            s.parse::<Ipv4Addr>()
                .map_err(|_| format!("{key} must be an IPv4 address"))
        };
        Ok(Some(Settings {
            name: format!("{}.{DOMAIN}", site.to_ascii_lowercase()),
            lan_ip: ip("lan_ip", lan_ip)?,
            resolver: text("resolver")?.map(|s| ip("resolver", s)).transpose()?,
        }))
    }
}

/// The host's view of DNS, faked in tests.
pub trait Resolver {
    /// The DNS servers this host was given, preferring the interface with `lan_ip`.
    fn servers(&self, lan_ip: Ipv4Addr) -> Result<Vec<Ipv4Addr>, String>;
    /// Asks `server` directly for the A records of `name` (empty: no such record).
    fn lookup_a(&self, server: Ipv4Addr, name: &str) -> Result<Vec<Ipv4Addr>, String>;
}

/// The outcome of one probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// `site` or `lan_ip` is not configured.
    Disabled,
    /// A LAN resolver answers with the LAN IP.
    Ok {
        /// The server that answered.
        resolver: Ipv4Addr,
    },
    /// No LAN resolver gives the right answer.
    Missing {
        /// What was seen.
        reason: String,
        /// What the site has to change.
        hint: String,
    },
}

impl Probe {
    /// The event code; none while disabled.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Probe::Disabled => None,
            Probe::Ok { .. } => Some(code::LOCAL_DNS_OK),
            Probe::Missing { .. } => Some(code::LOCAL_DNS_MISSING),
        }
    }
}

/// Asks the LAN resolvers in order; the first one that answers decides. A public
/// resolver is never asked: its answer is gone when the internet is.
pub fn probe(settings: Option<&Settings>, resolver: &dyn Resolver) -> Probe {
    let Some(s) = settings else {
        return Probe::Disabled;
    };
    let missing = |reason: String| Probe::Missing {
        reason,
        hint: format!(
            "Fix: add a static DNS record {} -> {} on the site's router or AD DNS, hand that \
             DNS server out by DHCP, and exempt {DOMAIN} from its DNS rebinding protection \
             (runbook docs/runbooks/pda-edge-local-dns.md).",
            s.name, s.lan_ip
        ),
    };
    let servers = match s.resolver {
        Some(r) => vec![r],
        None => match resolver.servers(s.lan_ip) {
            Ok(v) => v,
            Err(e) => return missing(format!("cannot read this host's DNS servers: {e}")),
        },
    };
    if servers.is_empty() {
        return missing("no DNS server found on this host".into());
    }
    let mut failures = Vec::new();
    for server in &servers {
        if !(server.is_private() || server.is_loopback() || server.is_link_local()) {
            failures.push(format!("{server} is not a LAN DNS server"));
            continue;
        }
        match resolver.lookup_a(*server, &s.name) {
            Err(e) => failures.push(format!("{server}: {e}")),
            Ok(ips) if ips.is_empty() => {
                return missing(format!("{server} has no record for {}", s.name));
            }
            Ok(ips) if ips.iter().all(|ip| *ip == s.lan_ip) => {
                return Probe::Ok { resolver: *server };
            }
            Ok(ips) => {
                let got: Vec<String> = ips.iter().map(ToString::to_string).collect();
                return missing(format!(
                    "{server} answers {} for {}, expected {}",
                    got.join(", "),
                    s.name,
                    s.lan_ip
                ));
            }
        }
    }
    missing(failures.join("; "))
}

struct LocalDns {
    resolver: Arc<dyn Resolver + Send + Sync>,
    every: Duration,
}

impl Module for LocalDns {
    fn name(&self) -> &str {
        MODULE
    }

    fn enabled_by_default(&self) -> bool {
        false
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        // A config change restarts the module, so the settings are read once.
        let settings = match Settings::from_config(ctx.config()) {
            Ok(s) => s,
            Err(e) => {
                let message = format!("local DNS probe disabled: {e}");
                ctx.report(
                    Severity::Warning,
                    code::CONFIG_INVALID,
                    &message,
                    Map::new(),
                );
                ctx.set_running(&message);
                ctx.set_metric(METRIC, "disabled");
                while !ctx.stop().wait_timeout(self.every) {}
                return Ok(());
            }
        };
        let mut last = None;
        loop {
            let result = probe(settings.as_ref(), self.resolver.as_ref());
            let (severity, message) = match &result {
                Probe::Disabled => (
                    Severity::Info,
                    "local DNS probe disabled: set site and lan_ip".to_string(),
                ),
                Probe::Ok { resolver } => (
                    Severity::Info,
                    format!("{}: resolver {resolver} answers", code::LOCAL_DNS_OK),
                ),
                Probe::Missing { reason, hint } => (
                    Severity::Warning,
                    format!("{}: {reason}. {hint}", code::LOCAL_DNS_MISSING),
                ),
            };
            ctx.set_running(&message);
            ctx.set_metric(METRIC, result.code().unwrap_or("disabled"));
            if let Some(c) = result.code()
                && last.as_ref() != Some(&result)
            {
                ctx.report(severity, c, &message, Map::new());
            }
            last = Some(result);
            if ctx.stop().wait_timeout(self.every) {
                return Ok(());
            }
        }
    }
}

/// The module with a chosen resolver and probe interval.
pub fn module_with(resolver: Arc<dyn Resolver + Send + Sync>, every: Duration) -> Factory {
    Arc::new(move || {
        Box::new(LocalDns {
            resolver: Arc::clone(&resolver),
            every,
        })
    })
}

/// The `pda_edge` module as the agent runs it: probes every five minutes.
pub fn local_dns_module() -> Factory {
    module_with(Arc::new(SystemResolver), EVERY)
}
