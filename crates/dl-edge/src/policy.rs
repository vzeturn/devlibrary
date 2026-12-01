//! Request admission rules that do not touch the network: the Host check (DNS rebinding,
//! ADR 0011 D1.3) and CORS with Private Network Access.

use crate::Response;

/// Whether `header` is `expected` or `expected:port`: exact name, ASCII case-insensitive,
/// optional decimal port in `1..=65535`. IP literals and anything else never match.
pub(crate) fn host_matches(header: &str, expected: &str) -> bool {
    let name = match header.split_once(':') {
        None => header,
        Some((name, port)) => {
            let digits =
                !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit());
            if !digits || !matches!(port.parse::<u32>(), Ok(1..=65535)) {
                return false;
            }
            name
        }
    };
    !name.is_empty() && name.eq_ignore_ascii_case(expected)
}

/// Whether a TLS server name (SNI) names the same host as the configured one.
pub(crate) fn sni_matches(sni: &str, expected: &str) -> bool {
    sni.eq_ignore_ascii_case(expected)
}

/// What the `Origin` header of a request means for CORS.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// No `Origin` header: not a cross-origin browser request.
    Absent,
    /// The one allowed origin.
    Allowed,
    /// Any other origin.
    Denied,
}

pub(crate) fn classify(origin: Option<&str>, app_origin: &str) -> Origin {
    match origin {
        None => Origin::Absent,
        // Origins are compared as sent: browsers serialize them in lower case.
        Some(o) if o == app_origin => Origin::Allowed,
        Some(_) => Origin::Denied,
    }
}

/// The methods and request headers the app may use. Fixed on purpose: no wildcard.
const ALLOW_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const ALLOW_HEADERS: &str = "Authorization, Content-Type, Idempotency-Key";

/// Marks a response as readable by `app_origin`.
pub(crate) fn add_cors(resp: &mut Response, app_origin: &str) {
    resp.set("Access-Control-Allow-Origin", app_origin);
    resp.set("Access-Control-Expose-Headers", "Retry-After");
}

/// `Vary: Origin` goes on every response, so caches never mix origins.
pub(crate) fn add_vary(resp: &mut Response) {
    resp.set("Vary", "Origin");
}

/// The answer to a preflight (`OPTIONS` with `Origin` and `Access-Control-Request-Method`).
///
/// Only the allowed origin gets CORS headers, and `Access-Control-Allow-Private-Network` is
/// added only for it and only when the browser asked with
/// `Access-Control-Request-Private-Network: true` (Private Network Access, WICG). Any other
/// origin gets 403 with no CORS headers.
pub(crate) fn preflight(
    origin: &Origin,
    app_origin: &str,
    wants_private_network: bool,
) -> Response {
    if *origin != Origin::Allowed {
        let mut r = Response::error(403, "origin_not_allowed");
        add_vary(&mut r);
        return r;
    }
    let mut r = Response::new(crate::response::status_code(204));
    add_cors(&mut r, app_origin);
    r.set("Access-Control-Allow-Methods", ALLOW_METHODS);
    r.set("Access-Control-Allow-Headers", ALLOW_HEADERS);
    r.set("Access-Control-Max-Age", "600");
    if wants_private_network {
        r.set("Access-Control-Allow-Private-Network", "true");
    }
    add_vary(&mut r);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_rules() {
        let e = "s1.lan.example.com";
        for ok in [
            "s1.lan.example.com",
            "S1.LAN.Example.COM",
            "s1.lan.example.com:8443",
            "s1.lan.example.com:1",
        ] {
            assert!(host_matches(ok, e), "{ok}");
        }
        for bad in [
            "",
            "s1.lan.example.com.",
            "s1.lan.example.com.evil.net",
            "evil.s1.lan.example.com",
            "s1.lan.example.com:",
            "s1.lan.example.com:0",
            "s1.lan.example.com:65536",
            "s1.lan.example.com:80a",
            "s1.lan.example.com:-1",
            "s1.lan.example.com:80:80",
            "127.0.0.1",
            "[::1]:443",
            ":443",
            "s1.lan.example.com@evil.net",
            " s1.lan.example.com",
        ] {
            assert!(!host_matches(bad, e), "{bad}");
        }
    }

    #[test]
    fn origin_rules() {
        let app = "https://app.example.com";
        assert_eq!(classify(None, app), Origin::Absent);
        assert_eq!(classify(Some(app), app), Origin::Allowed);
        for other in [
            "https://evil.example",
            "http://app.example.com",
            "https://app.example.com/",
            "null",
            "",
        ] {
            assert_eq!(classify(Some(other), app), Origin::Denied, "{other}");
        }
    }

    #[test]
    fn preflight_headers() {
        let app = "https://app.example.com";
        let ok = preflight(&Origin::Allowed, app, true);
        assert_eq!(ok.status.as_u16(), 204);
        assert_eq!(ok.headers.get("access-control-allow-origin"), Some(app));
        assert_eq!(
            ok.headers.get("access-control-allow-private-network"),
            Some("true")
        );
        assert_eq!(ok.headers.get("vary"), Some("Origin"));
        let no_pna = preflight(&Origin::Allowed, app, false);
        assert!(
            !no_pna
                .headers
                .contains("access-control-allow-private-network")
        );
        for denied in [Origin::Denied, Origin::Absent] {
            let r = preflight(&denied, app, true);
            assert_eq!(r.status.as_u16(), 403);
            assert!(
                r.headers
                    .iter()
                    .all(|(n, _)| !n.to_ascii_lowercase().starts_with("access-control"))
            );
        }
    }
}
