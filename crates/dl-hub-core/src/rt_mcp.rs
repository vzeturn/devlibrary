//! RT auth and MCP tool decisions (RT-3590 slice 13, was the pure parts of `middleware/rtAuth.ts` and
//! `services/mcpTools.ts`). The Access JWT check, the constant-time compare, the audit and D1 writes, the
//! redaction of request bodies, the tool table with its zod/JSON schemas, GitHub fetches and result shaping
//! stay in TS (IO, `crypto.subtle`, the hono context or regexes that are not worth a port).

use crate::js::is_js_ws;

/// JS `String.prototype.trim`.
fn trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

/// The decision of `requireRtToken` before the constant-time compare: the refusal reason
/// (`token_not_configured`, `token_shared`, `bearer_missing`), or `check\n<token>` when the caller's token
/// must still be compared with the configured one. An unset admin or MCP token arrives as `""`.
pub(crate) fn bearer(expected: &str, admin: &str, mcp: &str, header: &str) -> String {
    let expected = trim(expected);
    if expected.is_empty() {
        return "token_not_configured".into();
    }
    if expected == trim(admin) || expected == trim(mcp) {
        return "token_shared".into();
    }
    let token = header.strip_prefix("Bearer ").map_or("", trim);
    if token.is_empty() {
        return "bearer_missing".into();
    }
    format!("check\n{token}")
}

/// `/^[A-Za-z0-9._-]{1,64}$/`.
fn is_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `rt:<X-RT-User>`, or `rt:unknown` when the header is missing or not `/^[A-Za-z0-9._@-]{1,64}$/`.
pub(crate) fn actor(header: &str) -> String {
    let user = trim(header);
    let ok = (1..=64).contains(&user.len())
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'));
    format!("rt:{}", if ok { user } else { "unknown" })
}

/// The audit path of a known `/rt/v1` route with a plain id (`/rt/v1/bundles/:id`), else `/rt/v1/*`.
pub(crate) fn route_template(path: &str) -> &'static str {
    let Some(rest) = path.strip_prefix("/rt/v1/") else {
        return "/rt/v1/*";
    };
    let seg: Vec<&str> = rest.split('/').collect();
    match seg.as_slice() {
        ["agents"] => "/rt/v1/agents",
        ["bundles"] => "/rt/v1/bundles",
        ["modules"] => "/rt/v1/modules",
        ["bundles", id] if is_id(id) => "/rt/v1/bundles/:id",
        ["commands", id] if is_id(id) => "/rt/v1/commands/:id",
        ["agents", id, "attach"] if is_id(id) => "/rt/v1/agents/:id/attach",
        ["agents", id, "commands"] if is_id(id) => "/rt/v1/agents/:id/commands",
        ["agents", id, "survey", "iis"] if is_id(id) => "/rt/v1/agents/:id/survey/iis",
        ["agents", id, "adopt"] if is_id(id) => "/rt/v1/agents/:id/adopt",
        _ => "/rt/v1/*",
    }
}

/// Whether the MCP `admin_get` console may call `path`: under `/admin/`, no `..`, `//` or `%2`, and neither
/// a diagnostics download nor the admin HTML page (`/admin`, `/admin/`, `/admin?..`, `/admin/?..`).
pub(crate) fn admin_path_ok(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/admin/") else {
        return false;
    };
    if path.contains("..") || path.contains("//") || path.contains("%2") {
        return false;
    }
    if rest.is_empty() || rest.starts_with('?') {
        return false;
    }
    // /^\/admin\/diagnostics\/[^/]+\/download/
    if let Some(r) = rest.strip_prefix("diagnostics/") {
        if let Some((seg, tail)) = r.split_once('/') {
            if !seg.is_empty() && tail.starts_with("download") {
                return false;
            }
        }
    }
    true
}

/// `URLSearchParams.toString()` of the name/value pairs (form encoding), with a leading `?` unless empty.
pub(crate) fn query(pairs: &[&str]) -> String {
    let mut out = String::new();
    for kv in pairs.chunks_exact(2) {
        out.push(if out.is_empty() { '?' } else { '&' });
        form(kv[0], &mut out);
        out.push('=');
        form(kv[1], &mut out);
    }
    out
}

fn form(s: &str, out: &mut String) {
    for b in s.bytes() {
        match b {
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                out.push(char::from(b))
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

/// Operation `rtmcp`: the first argument names the decision.
pub(crate) fn run(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    match g(0) {
        "bearer" => bearer(g(1), g(2), g(3), g(4)),
        "actor" => actor(g(1)),
        "route" => route_template(g(1)).into(),
        "adminpath" => u8::from(admin_path_ok(g(1))).to_string(),
        "query" => query(a.get(1..).unwrap_or_default()),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_decisions() {
        assert_eq!(bearer("", "", "", "Bearer x"), "token_not_configured");
        assert_eq!(
            bearer(" \u{feff}", "", "", "Bearer x"),
            "token_not_configured"
        );
        assert_eq!(bearer("t", " t ", "", "Bearer t"), "token_shared");
        assert_eq!(bearer("t", "", "\tt", "Bearer t"), "token_shared");
        assert_eq!(bearer("t", "", "", "bearer t"), "bearer_missing");
        assert_eq!(bearer("t", "", "", "Bearer   "), "bearer_missing");
        assert_eq!(bearer("t", "", "", "Bearer"), "bearer_missing");
        assert_eq!(bearer("t", "", "", " Bearer t"), "bearer_missing");
        assert_eq!(
            bearer(" t\n", "a", "m", "Bearer \u{a0}x y\u{a0}"),
            "check\nx y"
        );
    }

    #[test]
    fn actor_and_route() {
        assert_eq!(actor(" a.b@c-d "), "rt:a.b@c-d");
        assert_eq!(actor(""), "rt:unknown");
        assert_eq!(actor("a b"), "rt:unknown");
        assert_eq!(actor(&"a".repeat(65)), "rt:unknown");
        assert_eq!(route_template("/rt/v1/bundles/x"), "/rt/v1/bundles/:id");
        assert_eq!(
            route_template("/rt/v1/agents/x/survey/iis"),
            "/rt/v1/agents/:id/survey/iis"
        );
        assert_eq!(route_template("/rt/v1/agents/"), "/rt/v1/*");
        assert_eq!(route_template("/rt/v1/bundles/a/b"), "/rt/v1/*");
        assert_eq!(route_template("/rt/v1/bundles/\u{e9}"), "/rt/v1/*");
    }

    #[test]
    fn admin_and_query() {
        assert!(admin_path_ok("/admin/agents?x=1"));
        assert!(!admin_path_ok("/admin/"));
        assert!(!admin_path_ok("/admin/?x"));
        assert!(!admin_path_ok("/admin/diagnostics/a/download"));
        assert!(!admin_path_ok("/admin/diagnostics//download"));
        assert!(admin_path_ok("/admin/diagnostics/a/b/download"));
        assert!(!admin_path_ok("/admin/a%2Fb"));
        assert_eq!(query(&[]), "");
        assert_eq!(query(&["a", "b c", "d", "\u{e9}*"]), "?a=b+c&d=%C3%A9*");
    }
}
