use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use dl_tls::ServerConfig;

use crate::Error;

/// A token bucket: `burst` requests at once, refilled at `per_second` tokens a second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateLimit {
    /// Bucket size; also the number of requests a quiet client may send back to back.
    pub burst: u32,
    /// Refill rate in tokens per second. `0.0` never refills (useful in tests).
    pub per_second: f64,
}

impl RateLimit {
    /// A limit of `burst` requests, refilled at `per_second`.
    pub const fn new(burst: u32, per_second: f64) -> RateLimit {
        RateLimit { burst, per_second }
    }

    fn check(&self, what: &'static str) -> Result<(), Error> {
        if self.burst == 0 || !self.per_second.is_finite() || self.per_second < 0.0 {
            return Err(Error::Config(what));
        }
        Ok(())
    }
}

/// Settings of an [`EdgeServer`](crate::EdgeServer). Build one with [`EdgeConfig::new`] and
/// change the public fields you need; [`EdgeServer::bind`](crate::EdgeServer::bind) validates
/// all of them.
#[derive(Clone)]
pub struct EdgeConfig {
    /// The address to listen on: the LAN interface address of the agent machine. A wildcard
    /// (`0.0.0.0`, `::`) or a public address is refused unless
    /// [`allow_any_interface`](Self::allow_any_interface) is set.
    pub bind: SocketAddr,
    /// Explicit opt-in to bind a wildcard or non-LAN address. Default `false`.
    pub allow_any_interface: bool,
    /// The only `Host` the server answers (ADR 0011 D1.3), e.g. `s1.lan.example.com`. Compared
    /// exactly and case-insensitively; a port in the request is allowed.
    pub host: String,
    /// The site name shown by `/edge/v1/health`. ASCII letters, digits, `.`, `-` and `_`.
    pub site: String,
    /// The only origin CORS allows, e.g. `https://app.example.com` (no path, no trailing slash).
    pub app_origin: String,
    /// The TLS credential. `None` serves plain TCP, which is for tests only and is therefore
    /// accepted only with a loopback [`bind`](Self::bind).
    pub tls: Option<ServerConfig>,
    /// Most connections served at once; the next one is closed at once. Default 64.
    pub max_connections: usize,
    /// Most connections one source IP may hold open at once (counted with the same slot as
    /// [`max_connections`](Self::max_connections), at accept); the next one from that IP is
    /// closed at once, so a single client cannot fill the server. IPv4-mapped IPv6 addresses
    /// count as their IPv4 address. Default 8.
    pub max_connections_per_ip: usize,
    /// Longest request line (method, target and version, without CRLF). Longer: 414. Default 8 KiB.
    pub max_request_line: usize,
    /// Largest request head (request line and headers, with the final blank line). Larger: 431.
    /// Default 16 KiB.
    pub max_head: usize,
    /// Most header fields in a request. More: 431. Default 64.
    pub max_headers: usize,
    /// Largest request body. A larger `Content-Length`: 413. Default 64 KiB.
    pub max_body: usize,
    /// Time allowed for one whole request (head and body) once its first byte arrived. Default 10 s.
    pub request_timeout: Duration,
    /// How long a keep-alive connection may wait for the next request. Default 30 s.
    pub idle_timeout: Duration,
    /// Time allowed for one write, and for each read of the TLS handshake (the handshake as a
    /// whole is bounded by [`request_timeout`](Self::request_timeout)). Default 10 s.
    pub io_timeout: Duration,
    /// Most requests served on one connection before it is closed. Default 1000.
    pub max_requests_per_connection: usize,
    /// Per source IP rate limit. Default 100 requests burst, 50 a second.
    pub ip_limit: RateLimit,
    /// Per bearer token (SHA-256 of the token) rate limit. Default 200 burst, 100 a second.
    pub token_limit: RateLimit,
    /// Most source IPs and tokens remembered by each limiter. Default 4096.
    pub max_rate_keys: usize,
    /// Frame and message limits of upgraded WebSocket connections. Default: 1 MiB each.
    pub ws: dl_ws::Config,
    /// Read timeout set on an upgraded stream before it is handed to the
    /// [`WsHandler`](crate::WsHandler); a handler loop wakes at least this often. Default 30 s.
    pub ws_read_timeout: Duration,
}

impl EdgeConfig {
    /// A configuration serving TLS with `tls` on `bind` for `host`; every other setting has
    /// the default documented on its field.
    pub fn new(
        bind: SocketAddr,
        host: impl Into<String>,
        site: impl Into<String>,
        app_origin: impl Into<String>,
        tls: ServerConfig,
    ) -> EdgeConfig {
        EdgeConfig::with_tls(bind, host.into(), site.into(), app_origin.into(), Some(tls))
    }

    fn with_tls(
        bind: SocketAddr,
        host: String,
        site: String,
        app_origin: String,
        tls: Option<ServerConfig>,
    ) -> EdgeConfig {
        EdgeConfig {
            bind,
            allow_any_interface: false,
            host,
            site,
            app_origin,
            tls,
            max_connections: 64,
            max_connections_per_ip: 8,
            max_request_line: 8 * 1024,
            max_head: 16 * 1024,
            max_headers: 64,
            max_body: 64 * 1024,
            request_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            io_timeout: Duration::from_secs(10),
            max_requests_per_connection: 1000,
            ip_limit: RateLimit::new(100, 50.0),
            token_limit: RateLimit::new(200, 100.0),
            max_rate_keys: 4096,
            ws: dl_ws::Config {
                max_message_size: 1 << 20,
                max_frame_size: 1 << 20,
            },
            ws_read_timeout: Duration::from_secs(30),
        }
    }

    /// Like [`new`](Self::new) but without TLS: plain TCP **for tests only**. Binding refuses
    /// any address that is not loopback, so a plain server can never face the LAN.
    pub fn plain_for_tests(
        bind: SocketAddr,
        host: impl Into<String>,
        site: impl Into<String>,
        app_origin: impl Into<String>,
    ) -> EdgeConfig {
        EdgeConfig::with_tls(bind, host.into(), site.into(), app_origin.into(), None)
    }

    /// Checks every setting; called by [`EdgeServer::bind`](crate::EdgeServer::bind).
    ///
    /// # Errors
    /// [`Error::Config`] naming the first problem found.
    pub fn validate(&self) -> Result<(), Error> {
        let ip = canonical_ip(self.bind.ip());
        if (ip.is_unspecified() || !is_lan(ip)) && !self.allow_any_interface {
            return Err(Error::Config(
                "bind address must be a LAN address (set allow_any_interface for a wildcard or public one)",
            ));
        }
        if self.tls.is_none() && !ip.is_loopback() {
            return Err(Error::Config(
                "plain TCP is for tests and needs a loopback bind",
            ));
        }
        check_host(&self.host)?;
        if self.site.is_empty()
            || self.site.len() > 64
            || !self
                .site
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(Error::Config(
                "site must be 1-64 characters of [A-Za-z0-9._-]",
            ));
        }
        check_origin(&self.app_origin)?;
        if self.max_connections == 0 {
            return Err(Error::Config("max_connections must be at least 1"));
        }
        if self.max_connections_per_ip == 0 {
            return Err(Error::Config("max_connections_per_ip must be at least 1"));
        }
        if self.max_request_line < 16 || self.max_request_line > self.max_head {
            return Err(Error::Config("max_request_line must be 16..=max_head"));
        }
        if self.max_head > 1 << 20 || self.max_headers == 0 || self.max_headers > 1000 {
            return Err(Error::Config(
                "max_head must be <= 1 MiB and max_headers 1..=1000",
            ));
        }
        if self.max_body > 64 << 20 {
            return Err(Error::Config("max_body must be at most 64 MiB"));
        }
        if self.request_timeout.is_zero()
            || self.idle_timeout.is_zero()
            || self.io_timeout.is_zero()
        {
            return Err(Error::Config("timeouts must not be zero"));
        }
        if self.ws_read_timeout.is_zero() {
            return Err(Error::Config("ws_read_timeout must not be zero"));
        }
        if self.max_requests_per_connection == 0 || self.max_rate_keys == 0 {
            return Err(Error::Config(
                "max_requests_per_connection and max_rate_keys must be at least 1",
            ));
        }
        self.ip_limit
            .check("ip_limit needs burst >= 1 and a finite rate >= 0")?;
        self.token_limit
            .check("token_limit needs burst >= 1 and a finite rate >= 0")?;
        Ok(())
    }
}

impl fmt::Debug for EdgeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeConfig")
            .field("bind", &self.bind)
            .field("host", &self.host)
            .field("site", &self.site)
            .field("app_origin", &self.app_origin)
            .field("tls", &self.tls.is_some())
            .field("max_connections", &self.max_connections)
            .field("max_connections_per_ip", &self.max_connections_per_ip)
            .field("max_body", &self.max_body)
            .finish_non_exhaustive()
    }
}

/// `::ffff:a.b.c.d` is the IPv4 address `a.b.c.d`.
pub(crate) fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Loopback, RFC 1918, link-local and (IPv6) unique-local addresses.
fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// A DNS name: dot-separated labels of letters, digits and inner hyphens.
fn check_host(host: &str) -> Result<(), Error> {
    let bad = Error::Config("host must be a DNS name (labels of letters, digits and inner '-')");
    if host.is_empty() || host.len() > 253 {
        return Err(bad);
    }
    for label in host.split('.') {
        let b = label.as_bytes();
        if b.is_empty()
            || b.len() > 63
            || b[0] == b'-'
            || b[b.len() - 1] == b'-'
            || !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
        {
            return Err(bad);
        }
    }
    Ok(())
}

/// `scheme://host[:port]` with no path, query, credentials or trailing slash.
fn check_origin(origin: &str) -> Result<(), Error> {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or(Error::Config(
            "app_origin must start with https:// or http://",
        ))?;
    if rest.is_empty()
        || !rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
    {
        return Err(Error::Config(
            "app_origin must be scheme://host[:port] only",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> EdgeConfig {
        EdgeConfig::plain_for_tests(
            "127.0.0.1:0".parse().unwrap(),
            "edge.example.com",
            "site-1",
            "https://app.example.com",
        )
    }

    #[test]
    fn defaults_validate() {
        plain().validate().unwrap();
    }

    #[test]
    fn bind_rules() {
        let mut c = plain();
        for (addr, any, ok) in [
            ("0.0.0.0:1", false, false),
            ("[::]:1", false, false),
            ("8.8.8.8:1", false, false),
            ("192.168.1.5:1", false, false), // LAN, but plain TCP needs loopback
            ("[::1]:1", false, true),
            ("[::ffff:127.0.0.1]:1", false, true),
            ("0.0.0.0:1", true, false), // wildcard allowed, plain still needs loopback
        ] {
            c.bind = addr.parse().unwrap();
            c.allow_any_interface = any;
            assert_eq!(c.validate().is_ok(), ok, "{addr} any={any}");
        }
    }

    #[test]
    fn field_rules() {
        let mut c = plain();
        c.host = "bad host".into();
        assert!(c.validate().is_err());
        c.host = "-a.example".into();
        assert!(c.validate().is_err());
        c.host = "a..b".into();
        assert!(c.validate().is_err());
        let mut c = plain();
        c.site = "a\"b".into();
        assert!(c.validate().is_err());
        for bad in [
            "https://app.example.com/",
            "app.example.com",
            "https://a@b",
            "https://",
        ] {
            let mut c = plain();
            c.app_origin = bad.into();
            assert!(c.validate().is_err(), "{bad}");
        }
        let mut c = plain();
        c.ip_limit = RateLimit::new(0, 1.0);
        assert!(c.validate().is_err());
        c.ip_limit = RateLimit::new(1, f64::NAN);
        assert!(c.validate().is_err());
    }
}
