//! Edge preamble of the hub Worker (RT-3590, strangler slice 1): the fallback-host gate and
//! `GET /healthz`, byte for byte what `src/index.ts` and `src/domain/hubUrls.ts` answered in TS.
//!
//! Only the plain, canonical cases are decided here (ASCII, lowercase http(s) hosts, simple paths).
//! Anything the WHATWG URL parser would normalise differently (percent escapes, IPv6, userinfo,
//! query on a configured hub URL, dot segments, numeric hosts, IDNA) answers [`Edge::Defer`] and the
//! TS code keeps serving it, so no TS behaviour is re-derived from guesses.

/// Most hosts an agent keeps; the agent applies the same cap.
pub const MAX_HUB_URLS: usize = 5;

/// The input is outside the plain subset: the TS side decides.
#[derive(Debug, PartialEq, Eq)]
pub struct Unsure;

/// What the Rust edge decided for one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Edge {
    /// Not decided here: the TS Worker handles the request.
    Defer,
    /// Answer with this status, JSON body.
    Json(u16, &'static str),
}

/// One parsed absolute URL, normalised the way `new URL()` would for the plain subset.
struct Plain {
    scheme: &'static str,
    host: String,
    /// `host[:port]`, default port dropped (`URL.host`).
    authority: String,
    /// `URL.pathname` (starts with `/`).
    path: String,
    /// The text after the path started with `?` or `#`.
    tail: bool,
}

enum Parsed {
    Ok(Plain),
    /// Valid URL syntax that `validHubUrl` rejects for sure (wrong scheme, plain http to a remote host).
    Reject,
    /// Outside the plain subset: let TS decide.
    Unsure,
}

fn path_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'/' | b'-')
}

fn parse(raw: &str) -> Parsed {
    let (scheme, default_port) = if let Some(r) = raw.strip_prefix("https://") {
        let _ = r;
        ("https", 443u32)
    } else if raw.starts_with("http://") {
        ("http", 80u32)
    } else if let Some((s, r)) = raw.split_once("://") {
        // Any other well-formed scheme with an authority is rejected by validHubUrl (or fails to parse).
        let ok = !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_lowercase())
            && !r.is_empty()
            && !r.contains(|c: char| c.is_whitespace());
        return if ok { Parsed::Reject } else { Parsed::Unsure };
    } else {
        return Parsed::Unsure;
    };
    let rest = &raw[scheme.len() + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, after) = rest.split_at(end);
    let (host, port) = match auth.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (auth, None),
    };
    let host_ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && !host.starts_with('.')
        && !host.contains("..")
        && !host.contains("xn--");
    if !host_ok {
        return Parsed::Unsure;
    }
    // A numeric last label is an IPv4 candidate: only the literal 127.0.0.1 is trusted.
    let last = host.trim_end_matches('.').rsplit('.').next().unwrap_or("");
    if last.bytes().all(|b| b.is_ascii_digit()) && host != "127.0.0.1" {
        return Parsed::Unsure;
    }
    let port = match port {
        None => None,
        Some(p) if !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) => {
            match p.parse::<u32>() {
                Ok(n) if n <= 65535 => Some(n),
                _ => return Parsed::Unsure,
            }
        }
        Some(_) => return Parsed::Unsure,
    };
    let tail = after.starts_with(['?', '#']);
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    let path = &after[..path_end];
    if !path.bytes().all(path_char) || path.split('/').any(|s| s == "." || s == "..") {
        return Parsed::Unsure;
    }
    let authority = match port {
        Some(n) if n != default_port => format!("{host}:{n}"),
        _ => host.to_string(),
    };
    let loopback = host == "localhost" || host == "127.0.0.1";
    if scheme == "http" && !loopback {
        return Parsed::Reject;
    }
    Parsed::Ok(Plain {
        scheme: if scheme == "https" { "https" } else { "http" },
        host: host.to_string(),
        authority,
        path: if path.is_empty() {
            "/".into()
        } else {
            path.into()
        },
        tail: tail || after.len() > path_end,
    })
}

/// `validHubUrl`: `Some(base)` for a usable base URL, `None` for a rejected one, `Err(Unsure)` when unsure.
fn valid_hub_url(raw: &str) -> Result<Option<String>, Unsure> {
    match parse(
        raw.trim_matches(|c: char| c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0c'),
    ) {
        Parsed::Unsure => Err(Unsure),
        Parsed::Reject => Ok(None),
        Parsed::Ok(u) => {
            if u.tail {
                return Err(Unsure); // an empty "?"/"#" is falsy in JS but present here: not worth guessing
            }
            let path = u.path.trim_end_matches('/');
            let _ = &u.host;
            Ok(Some(format!("{}://{}{}", u.scheme, u.authority, path)))
        }
    }
}

/// `hubUrls`: valid, deduplicated, primary first, at most [`MAX_HUB_URLS`]; `Err(Unsure)` when unsure.
pub fn hub_urls(value: &str) -> Result<Vec<String>, Unsure> {
    if value
        .bytes()
        .any(|b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c) || b >= 0x7f)
    {
        return Err(Unsure);
    }
    let mut out: Vec<String> = Vec::new();
    for part in value.split(',') {
        if part
            .trim_matches(|c: char| c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0c')
            .is_empty()
        {
            continue;
        }
        if let Some(url) = valid_hub_url(part)?
            && !out.contains(&url)
            && out.len() < MAX_HUB_URLS
        {
            out.push(url);
        }
    }
    Ok(out)
}

/// `primaryHost`: the host of the first hub URL, `None` when not configured.
pub fn primary_host(value: &str) -> Result<Option<String>, Unsure> {
    Ok(match hub_urls(value)?.first() {
        None => None,
        Some(first) => match parse(first) {
            Parsed::Ok(u) => Some(u.authority),
            _ => return Err(Unsure),
        },
    })
}

/// `servedOnFallback`: paths a fallback host serves.
pub fn served_on_fallback(path: &str) -> bool {
    matches!(path, "/healthz" | "/install.ps1" | "/uninstall.ps1")
        || path.starts_with("/v1/")
        || path.starts_with("/install/")
}

/// Decides one request: `hub_urls` is the `HUB_URLS` variable ("" when unset).
pub fn decide(method: &str, url: &str, hub_urls_var: &str) -> Edge {
    let req = match parse(url) {
        Parsed::Ok(u) => u,
        _ => return Edge::Defer,
    };
    let Ok(primary) = primary_host(hub_urls_var) else {
        return Edge::Defer;
    };
    if let Some(p) = primary
        && req.authority != p
        && !served_on_fallback(&req.path)
    {
        return Edge::Json(404, r#"{"error":"not_found"}"#);
    }
    if method == "GET" && req.path == "/healthz" {
        return Edge::Json(200, r#"{"ok":true}"#);
    }
    Edge::Defer
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "https://hub.test, https://agent-hub.example.workers.dev/";

    #[test]
    fn hub_urls_normalise_dedupe_and_cap() {
        assert_eq!(
            hub_urls(LIST).unwrap(),
            ["https://hub.test", "https://agent-hub.example.workers.dev"]
        );
        assert_eq!(
            hub_urls("https://a.test:443/x//, https://a.test/x").unwrap(),
            ["https://a.test/x"]
        );
        assert_eq!(
            hub_urls("http://hub.test, ftp://x.test, , http://localhost:8787/").unwrap(),
            ["http://localhost:8787"]
        );
        let six = "https://a.test,https://b.test,https://c.test,https://d.test,https://e.test,https://f.test";
        assert_eq!(hub_urls(six).unwrap().len(), MAX_HUB_URLS);
    }

    #[test]
    fn exotic_input_defers() {
        for v in [
            "https://u:p@a.test",
            "https://a.test?q=1",
            "https://[::1]",
            "https://a.test/%41",
            "https://1.2.3/",
            "https://a.test/../x",
            "https://exämple.test",
        ] {
            assert!(hub_urls(v).is_err(), "{v}");
        }
    }

    #[test]
    fn ports_and_trailing_slashes_normalise_like_url() {
        for (raw, want) in [
            ("https://a.test:443", "https://a.test"),
            ("https://a.test:0443/", "https://a.test"),
            ("https://a.test:8443///", "https://a.test:8443"),
            ("http://localhost:80/x/", "http://localhost/x"),
            ("http://127.0.0.1:8787", "http://127.0.0.1:8787"),
            ("  https://a.test/b/c/  ", "https://a.test/b/c"),
        ] {
            assert_eq!(hub_urls(raw).expect(raw), [want], "{raw}");
        }
        assert!(hub_urls("https://a.test:99999").is_err());
    }

    #[test]
    fn primary_host_keeps_a_non_default_port() {
        assert_eq!(primary_host("").unwrap(), None);
        assert_eq!(
            primary_host("https://a.test:8443/x, https://b.test")
                .unwrap()
                .as_deref(),
            Some("a.test:8443")
        );
        assert_eq!(primary_host("ftp://x.test").unwrap(), None);
    }

    #[test]
    fn fallback_paths() {
        for p in [
            "/healthz",
            "/install.ps1",
            "/uninstall.ps1",
            "/v1/heartbeat",
            "/install/report",
        ] {
            assert!(served_on_fallback(p), "{p}");
        }
        for p in ["/", "/admin", "/bench/x", "/installx", "/healthz/", "/v1"] {
            assert!(!served_on_fallback(p), "{p}");
        }
    }

    #[test]
    fn gate_and_health() {
        assert_eq!(
            decide("GET", "https://hub.test/healthz", LIST),
            Edge::Json(200, r#"{"ok":true}"#)
        );
        assert_eq!(
            decide("GET", "https://other.test/admin/agents", LIST),
            Edge::Json(404, r#"{"error":"not_found"}"#)
        );
        assert_eq!(
            decide("GET", "https://other.test/v1/heartbeat", LIST),
            Edge::Defer
        );
        assert_eq!(decide("GET", "https://hub.test/admin", LIST), Edge::Defer);
        assert_eq!(
            decide("POST", "https://hub.test/healthz", LIST),
            Edge::Defer
        );
        assert_eq!(
            decide("GET", "https://other.test/healthz", ""),
            Edge::Json(200, r#"{"ok":true}"#)
        );
        assert_eq!(decide("GET", "https://other.test/bench/x", ""), Edge::Defer);
        assert_eq!(decide("GET", "https://hub.test/a%20b", LIST), Edge::Defer);
    }
}
