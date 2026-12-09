//! The real resolver: finds the host's DNS servers and asks them over UDP.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use super::{Resolver, wire};

/// DNS as this host sees it.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn servers(&self, lan_ip: Ipv4Addr) -> Result<Vec<Ipv4Addr>, String> {
        host_servers(lan_ip)
    }

    fn lookup_a(&self, server: Ipv4Addr, name: &str) -> Result<Vec<Ipv4Addr>, String> {
        let addr = SocketAddr::from((server, 53));
        wire::query_a(addr, name, Duration::from_secs(2), 2)
    }
}

/// One network interface as the Windows registry describes it.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Default)]
pub(super) struct Interface {
    pub(super) dhcp_ip: String,
    pub(super) static_ips: Vec<String>,
    pub(super) dhcp_servers: String,
    pub(super) static_servers: String,
}

/// The resolvers of the interface holding `lan_ip` (all interfaces when none
/// does), the DHCP-advertised ones ahead of hand-typed ones.
#[cfg(any(windows, test))]
pub(super) fn pick(interfaces: &[Interface], lan_ip: Ipv4Addr) -> Vec<Ipv4Addr> {
    let ip = lan_ip.to_string();
    let holding: Vec<&Interface> = interfaces
        .iter()
        .filter(|i| i.dhcp_ip == ip || i.static_ips.contains(&ip))
        .collect();
    let chosen = if holding.is_empty() {
        interfaces.iter().collect()
    } else {
        holding
    };
    let join = |f: fn(&Interface) -> &str| {
        let all: Vec<&str> = chosen.iter().map(|i| f(i)).collect();
        parse_server_list(&all.join(" "))
    };
    let dhcp = join(|i| &i.dhcp_servers);
    if dhcp.is_empty() {
        join(|i| &i.static_servers)
    } else {
        dhcp
    }
}

/// IPv4 addresses of a space or comma separated list, first occurrence only.
#[cfg(any(windows, test))]
pub(super) fn parse_server_list(text: &str) -> Vec<Ipv4Addr> {
    unique(text.split([' ', ',']).filter_map(|s| s.trim().parse().ok()))
}

/// The IPv4 `nameserver` lines of a resolv.conf.
#[cfg(any(not(windows), test))]
pub(super) fn parse_resolv_conf(text: &str) -> Vec<Ipv4Addr> {
    unique(text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("nameserver"))
            .then(|| words.next()?.parse().ok())
            .flatten()
    }))
}

fn unique(ips: impl Iterator<Item = Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for ip in ips {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

#[cfg(not(windows))]
fn host_servers(_lan_ip: Ipv4Addr) -> Result<Vec<Ipv4Addr>, String> {
    let text = std::fs::read_to_string("/etc/resolv.conf")
        .map_err(|e| format!("/etc/resolv.conf: {e}"))?;
    Ok(parse_resolv_conf(&text))
}

#[cfg(windows)]
fn host_servers(lan_ip: Ipv4Addr) -> Result<Vec<Ipv4Addr>, String> {
    use dl_winos::registry::{Hive, Key, Value, View};

    const PATH: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
    let fail = |e: dl_winos::Error| format!("registry {PATH}: {e}");
    let root = Key::open(Hive::LocalMachine, PATH, View::Default).map_err(fail)?;
    let mut interfaces = Vec::new();
    for name in root.subkeys().map_err(fail)? {
        let key = root.open_subkey(&name).map_err(fail)?;
        let text = |value: &str| match key.value(value).map_err(fail)? {
            Some(Value::String(s) | Value::ExpandString(s)) => Ok::<_, String>(s),
            _ => Ok(String::new()),
        };
        let static_ips = match key.value("IPAddress").map_err(fail)? {
            Some(Value::MultiString(v)) => v,
            _ => Vec::new(),
        };
        interfaces.push(Interface {
            dhcp_ip: text("DhcpIPAddress")?,
            static_ips,
            dhcp_servers: text("DhcpNameServer")?,
            static_servers: text("NameServer")?,
        });
    }
    Ok(pick(&interfaces, lan_ip))
}
