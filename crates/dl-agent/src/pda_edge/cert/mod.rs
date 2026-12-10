//! The on-site certificate (RT-2352 slice S5, docs/decisions/0015-lan-first-pda-order-on-site.md,
//! D3): the module `pda_cert` makes the host's key and a CSR for exactly `<site>.lan.azolo.vn`,
//! reports both with the LAN address, and installs the certificate the hub sends back as the
//! `pda.cert` command. The private key never leaves the host.
//!
//! Config (`modules.pda_cert`): `site` (a DNS label; unset means idle), `lan_ip` (overrides the
//! detected address) and `allow` (private CIDR ranges that replace RFC 1918 in the firewall
//! rule).

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_json::{Map, Value};

use super::secrets::{DpapiSealer, Sealer};
use super::{EdgeError, Layout, code};
use crate::command::Command;
use crate::report::Severity;
use crate::supervisor::{Factory, Module, ModuleContext};
use crate::{Error, now};

mod apply;
mod der;
pub mod firewall;
pub mod keys;
#[cfg(windows)]
mod keys_win;

#[cfg(test)]
mod tests;

use firewall::{Firewall, PRIVATE_RANGES, PowershellFirewall};
use keys::{KeyPair, Keys, SystemKeys};

const MODULE: &str = "pda_cert";
/// The command that carries an issued certificate: `{"name": .., "chain_pem": ..}`.
const COMMAND: &str = "pda.cert";
/// The agent warns when the certificate has fewer days left than this.
const WARN_DAYS: u64 = 21;

/// This host's address on the LAN.
pub trait Net: Send + Sync {
    /// The private IPv4 address other machines reach this host on.
    fn lan_ip(&self) -> Result<Ipv4Addr, String>;
}

/// The address of the interface that holds the default route.
#[derive(Debug, Default)]
pub struct SystemNet;

impl Net for SystemNet {
    fn lan_ip(&self) -> Result<Ipv4Addr, String> {
        // Connecting a UDP socket only picks a route; nothing is sent.
        let socket = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| e.to_string())?;
        socket
            .connect(("192.0.2.1", 9))
            .map_err(|e| format!("no route: {e}"))?;
        match socket.local_addr().map_err(|e| e.to_string())?.ip() {
            IpAddr::V4(ip) if ip.is_private() => Ok(ip),
            ip => Err(format!(
                "{ip} is not a private address; set modules.pda_cert.lan_ip"
            )),
        }
    }
}

/// Everything the module touches outside its own data folder.
#[derive(Clone)]
pub struct Parts {
    /// Key generation and signing.
    pub keys: Arc<dyn Keys>,
    /// Seals the stored private key.
    pub sealer: Arc<dyn Sealer + Send + Sync>,
    /// Installs the inbound rule.
    pub firewall: Arc<dyn Firewall>,
    /// Finds the LAN address.
    pub net: Arc<dyn Net>,
    /// How often the address, certificate and configuration are checked.
    pub every: Duration,
    /// How often commands are picked up.
    pub poll: Duration,
}

/// The module with the given parts.
pub fn module_with(parts: Parts) -> Factory {
    Arc::new(move || {
        Box::new(PdaCert {
            parts: parts.clone(),
        })
    })
}

/// The module as it runs on a store host.
pub fn pda_cert_module() -> Factory {
    module_with(Parts {
        keys: Arc::new(SystemKeys),
        sealer: Arc::new(DpapiSealer),
        firewall: Arc::new(PowershellFirewall),
        net: Arc::new(SystemNet),
        every: Duration::from_secs(60),
        poll: Duration::from_secs(1),
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Settings {
    name: String,
    lan_ip: Option<Ipv4Addr>,
    ranges: Vec<String>,
}

impl Settings {
    /// `Ok(None)` when no site is set.
    fn from_config(section: &Value) -> Result<Option<Settings>, String> {
        let text = |key: &str| match section.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_str()
                .map(|s| Some(s.trim().to_ascii_lowercase()))
                .ok_or_else(|| format!("{key} must be a string")),
        };
        let Some(site) = text("site")?.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let label = site.len() <= 63
            && !site.starts_with('-')
            && !site.ends_with('-')
            && site.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !label {
            return Err("site must be a single DNS label".to_string());
        }
        let lan_ip = match text("lan_ip")?.filter(|s| !s.is_empty()) {
            None => None,
            Some(s) => Some(
                s.parse::<Ipv4Addr>()
                    .ok()
                    .filter(Ipv4Addr::is_private)
                    .ok_or("lan_ip must be a private IPv4 address")?,
            ),
        };
        let ranges = match section.get("allow") {
            None | Some(Value::Null) => PRIVATE_RANGES.map(String::from).to_vec(),
            Some(v) => {
                let wrong = "allow must be a list of private CIDR ranges";
                let list = v.as_array().filter(|l| !l.is_empty()).ok_or(wrong)?;
                list.iter()
                    .map(|r| {
                        r.as_str()
                            .filter(|r| firewall::is_private_range(r))
                            .map(String::from)
                            .ok_or_else(|| wrong.to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?
            }
        };
        Ok(Some(Settings {
            name: format!("{site}.lan.azolo.vn"),
            lan_ip,
            ranges,
        }))
    }
}

struct PdaCert {
    parts: Parts,
}

impl Module for PdaCert {
    fn name(&self) -> &str {
        MODULE
    }

    fn enabled_by_default(&self) -> bool {
        false
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        // A config change restarts the module, so the settings are read once.
        let settings = match Settings::from_config(ctx.config()) {
            Ok(Some(s)) => s,
            Ok(None) => return self.idle(ctx, "no site configured"),
            Err(e) => {
                let message = format!("on-site certificate disabled: {e}");
                ctx.report(
                    Severity::Warning,
                    code::CONFIG_INVALID,
                    &message,
                    Map::new(),
                );
                return self.idle(ctx, &message);
            }
        };
        let mut site = Site {
            settings,
            layout: Layout::new(ctx.agent_data_dir()),
            parts: self.parts.clone(),
            key: None,
            csr: None,
            firewall_done: false,
            problem: None,
            warned_days: None,
        };
        let mut checked: Option<Instant> = None;
        loop {
            if checked.is_none_or(|at| at.elapsed() >= self.parts.every) {
                site.tick(ctx);
                checked = Some(Instant::now());
            }
            while let Some(command) = ctx.next_command() {
                match site.command(&command) {
                    Ok(output) => {
                        ctx.complete(&command.id, true, &output);
                        // Report the new expiry without waiting for the next check.
                        checked = None;
                    }
                    Err(e) => {
                        let message = e.to_string();
                        ctx.report(Severity::Error, e.code, &message, Map::new());
                        ctx.complete(&command.id, false, &message);
                    }
                }
            }
            if ctx.stop().wait_timeout(self.parts.poll) {
                return Ok(());
            }
        }
    }
}

impl PdaCert {
    /// Waits for a config change, refusing any command meanwhile.
    fn idle(&self, ctx: &ModuleContext, why: &str) -> Result<(), Error> {
        ctx.set_running(why);
        loop {
            while let Some(command) = ctx.next_command() {
                ctx.complete(&command.id, false, why);
            }
            if ctx.stop().wait_timeout(self.parts.poll) {
                return Ok(());
            }
        }
    }
}

/// One configured site while the module runs.
struct Site {
    settings: Settings,
    layout: Layout,
    parts: Parts,
    key: Option<KeyPair>,
    csr: Option<String>,
    firewall_done: bool,
    /// The failure last reported, so it is reported once.
    problem: Option<String>,
    /// Days left at the last expiry warning.
    warned_days: Option<u64>,
}

fn failed(what: &str, e: impl std::fmt::Display) -> EdgeError {
    EdgeError::new(code::CERT_FAILED, format!("{what}: {e}"))
}

impl Site {
    fn tick(&mut self, ctx: &ModuleContext) {
        match self.refresh(ctx) {
            Ok(status) => {
                self.problem = None;
                ctx.set_running(&status);
            }
            Err(e) => {
                let message = e.to_string();
                ctx.set_running(&message);
                if self.problem.as_ref() != Some(&message) {
                    ctx.report(Severity::Error, e.code, &message, Map::new());
                    self.problem = Some(message);
                }
            }
        }
    }

    fn lan_ip(&self) -> Result<Ipv4Addr, EdgeError> {
        match self.settings.lan_ip {
            Some(ip) => Ok(ip),
            None => self
                .parts
                .net
                .lan_ip()
                .map_err(|e| failed("find the LAN address", e)),
        }
    }

    fn key(&mut self) -> Result<KeyPair, EdgeError> {
        if let Some(key) = &self.key {
            return Ok(key.clone());
        }
        let key = keys::load_or_create(
            &self.layout,
            self.parts.keys.as_ref(),
            self.parts.sealer.as_ref(),
        )?;
        self.key = Some(key.clone());
        Ok(key)
    }

    fn csr(&mut self) -> Result<String, EdgeError> {
        if let Some(csr) = &self.csr {
            return Ok(csr.clone());
        }
        let key = self.key()?;
        let info = der::request_info(&self.settings.name, &key.x, &key.y);
        let signature = self
            .parts
            .keys
            .sign(&key, &der::digest(&info))
            .map_err(|e| failed("sign the certificate request", e))?;
        let csr = der::request_pem(&info, &signature);
        self.csr = Some(csr.clone());
        Ok(csr)
    }

    /// The installed certificate, if it is for the configured name.
    fn current(&self) -> Result<Option<apply::Current>, EdgeError> {
        Ok(apply::current(&self.layout)?.filter(|c| c.name == self.settings.name))
    }

    /// Reports what the hub needs, then makes the firewall and Kestrel match.
    fn refresh(&mut self, ctx: &ModuleContext) -> Result<String, EdgeError> {
        let ip = self.lan_ip()?;
        let csr = self.csr()?;
        let current = self.current()?;
        ctx.set_metric("edge_name", self.settings.name.as_str());
        ctx.set_metric("lan_ip", ip.to_string());
        ctx.set_metric("csr", csr);
        match &current {
            Some(c) => ctx.set_metric("cert_not_after", c.not_after),
            None => ctx.set_metric("cert_not_after", Value::Null),
        }
        if let Some(c) = &current {
            self.warn_expiry(ctx, c);
        }
        if !self.firewall_done {
            self.parts
                .firewall
                .apply(&firewall::rule_script(&self.settings.ranges))
                .map_err(|e| failed("install the firewall rule", e))?;
            self.firewall_done = true;
        }
        let name = &self.settings.name;
        Ok(match current {
            None => format!("waiting for a certificate for {name}"),
            Some(c) if apply::ensure_config(&self.layout, ip, &c)? => {
                format!("serving https://{name} on {ip}")
            }
            Some(_) => format!("certificate for {name} ready; PDA Order is not installed"),
        })
    }

    fn warn_expiry(&mut self, ctx: &ModuleContext, current: &apply::Current) {
        let days = current.not_after.saturating_sub(now()) / 86_400;
        if days >= WARN_DAYS {
            self.warned_days = None;
        } else if self.warned_days != Some(days) {
            let message = format!(
                "the certificate for {} expires in {days} days",
                current.name
            );
            ctx.report(Severity::Warning, code::CERT_EXPIRING, &message, Map::new());
            self.warned_days = Some(days);
        }
    }

    /// Installs the certificate carried by a `pda.cert` command.
    fn command(&mut self, command: &Command) -> Result<String, EdgeError> {
        if command.kind != COMMAND {
            return Err(failed("unknown command", &command.kind));
        }
        let text = |key: &str| {
            command
                .args
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| failed(COMMAND, format!("missing {key}")))
        };
        let (name, chain) = (text("name")?, text("chain_pem")?);
        if name != self.settings.name {
            return Err(failed(
                "certificate refused",
                format!("this site is {}, not {name}", self.settings.name),
            ));
        }
        let key = self.key()?;
        let current = apply::install(&self.layout, &key, name, chain, now())?;
        let ip = self.lan_ip()?;
        Ok(if apply::ensure_config(&self.layout, ip, &current)? {
            format!("certificate installed for {name}; Kestrel reloads it")
        } else {
            format!("certificate saved for {name}; PDA Order is not installed")
        })
    }
}
