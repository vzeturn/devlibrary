//! Edge preamble of the hub Worker (RT-3590, strangler slice 1): the fallback-host gate and
//! `GET /healthz`, byte for byte what `src/index.ts` and `src/domain/hubUrls.ts` answered in TS.
//!
//! Config parsing is plain-subset only: a HUB_URLS entry outside it (userinfo, query, IPv6, escapes,
//! dot segments, numeric or IDNA hosts) is invalid, like any other bad entry. Request URLs come
//! from the runtime already normalised, so they are only split into authority and path.

/// Most hosts an agent keeps; the agent applies the same cap.
pub const MAX_HUB_URLS: usize = 5;

/// What the Rust edge decided for one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Edge {
    /// The request passes the edge: the TS routes handle it.
    Pass,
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
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    // A non-empty query or fragment (an empty "?" / "#" is falsy for URL.search / URL.hash).
    let tail = after.len() > path_end && {
        let (q, f) = after[path_end..]
            .split_once('#')
            .map_or((&after[path_end..], ""), |(q, f)| (q, f));
        q.len() > 1 || !f.is_empty()
    };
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
        tail,
    })
}

/// `validHubUrl`: `Some(base)` for a usable base URL, `None` for a rejected one.
fn valid_hub_url(raw: &str) -> Option<String> {
    let t = raw.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
    let lowered = match t.find("://") {
        Some(i) => {
            let rs = i + 3;
            let end = t[rs..].find(['/', '?', '#']).map_or(t.len(), |e| rs + e);
            format!("{}{}", t[..end].to_ascii_lowercase(), &t[end..])
        }
        None => t.to_string(),
    };
    match parse(&lowered) {
        Parsed::Ok(u) if !u.tail => {
            let path = u.path.trim_end_matches('/');
            let _ = &u.host;
            Some(format!("{}://{}{}", u.scheme, u.authority, path))
        }
        _ => None,
    }
}

/// `hubUrls`: valid, deduplicated, primary first, at most [`MAX_HUB_URLS`].
pub fn hub_urls(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in value.split(',') {
        if let Some(url) = valid_hub_url(part)
            && !out.contains(&url)
            && out.len() < MAX_HUB_URLS
        {
            out.push(url);
        }
    }
    out
}

/// `primaryHost`: the host of the first hub URL, `None` when not configured.
pub fn primary_host(value: &str) -> Option<String> {
    let first = hub_urls(value).into_iter().next()?;
    match parse(&first) {
        Parsed::Ok(u) => Some(u.authority),
        _ => None,
    }
}

/// `servedOnFallback`: paths a fallback host serves.
pub fn served_on_fallback(path: &str) -> bool {
    matches!(path, "/healthz" | "/install.ps1" | "/uninstall.ps1")
        || path.starts_with("/v1/")
        || path.starts_with("/install/")
}

/// Authority and path of a runtime-normalised request URL.
fn request_target(url: &str) -> Option<(&str, &str)> {
    let rest = &url[url.find("://")? + 3..];
    let a_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, after) = rest.split_at(a_end);
    let path = &after[..after.find(['?', '#']).unwrap_or(after.len())];
    Some((auth, if path.is_empty() { "/" } else { path }))
}

/// Decides one request: `hub_urls_var` is the `HUB_URLS` variable ("" when unset).
pub fn decide(method: &str, url: &str, hub_urls_var: &str) -> Edge {
    let Some((auth, path)) = request_target(url) else {
        return Edge::Pass;
    };
    if let Some(p) = primary_host(hub_urls_var)
        && auth != p
        && !served_on_fallback(path)
    {
        return Edge::Json(404, r#"{"error":"not_found"}"#);
    }
    if matches!(method, "GET" | "HEAD") && path == "/healthz" {
        return Edge::Json(200, r#"{"ok":true}"#);
    }
    Edge::Pass
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "https://hub.test, https://agent-hub.example.workers.dev/";

    #[test]
    fn hub_urls_normalise_dedupe_and_cap() {
        assert_eq!(
            hub_urls(LIST),
            ["https://hub.test", "https://agent-hub.example.workers.dev"]
        );
        assert_eq!(
            hub_urls("https://a.test:443/x//, https://A.test/x"),
            ["https://a.test/x"]
        );
        assert_eq!(
            hub_urls("http://hub.test, ftp://x.test, , http://localhost:8787/"),
            ["http://localhost:8787"]
        );
        let six = "https://a.test,https://b.test,https://c.test,https://d.test,https://e.test,https://f.test";
        assert_eq!(hub_urls(six).len(), MAX_HUB_URLS);
    }

    #[test]
    fn exotic_config_is_invalid() {
        for v in [
            "https://u:p@a.test",
            "https://a.test?q=1",
            "https://a.test/#x",
            "https://[::1]",
            "https://a.test/%41",
            "https://1.2.3/",
            "https://a.test/../x",
            "https://exämple.test",
            "x.test",
        ] {
            assert!(hub_urls(v).is_empty(), "{v}");
        }
    }

    #[test]
    fn primary_host_keeps_a_non_default_port() {
        assert_eq!(
            primary_host("https://a.test:8443/x").as_deref(),
            Some("a.test:8443")
        );
        assert_eq!(
            primary_host("https://a.test:443").as_deref(),
            Some("a.test")
        );
        assert_eq!(primary_host(""), None);
    }

    #[test]
    fn fallback_paths() {
        assert!(
            served_on_fallback("/v1/heartbeat")
                && served_on_fallback("/install/x")
                && served_on_fallback("/uninstall.ps1")
        );
        assert!(!served_on_fallback("/admin/agents") && !served_on_fallback("/v1"));
    }

    #[test]
    fn gate_and_health() {
        let ok = Edge::Json(200, r#"{"ok":true}"#);
        let nf = Edge::Json(404, r#"{"error":"not_found"}"#);
        assert_eq!(decide("GET", "https://hub.test/healthz", LIST), ok);
        assert_eq!(
            decide("GET", "https://other.test/admin/agents?x=%41", LIST),
            nf
        );
        assert_eq!(
            decide("GET", "https://other.test/v1/heartbeat", LIST),
            Edge::Pass
        );
        assert_eq!(decide("GET", "https://hub.test/admin", LIST), Edge::Pass);
        assert_eq!(decide("POST", "https://hub.test/healthz", LIST), Edge::Pass);
        assert_eq!(decide("HEAD", "https://hub.test/healthz", LIST), ok);
        assert_eq!(decide("GET", "https://other.test/healthz", ""), ok);
        assert_eq!(decide("GET", "https://hub.test/a%20b", LIST), Edge::Pass);
        assert_eq!(decide("GET", "https://[::1]:8/x", LIST), nf);
    }
}
