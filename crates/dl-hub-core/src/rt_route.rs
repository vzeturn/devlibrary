//! RT and admin route decisions (RT-3590 slice 14, was the pure parts of `routes/rt.ts`, `routes/admin.ts` and
//! `services/admin.ts`): command kind and secret gate, command status words, migrate and diagnostics answer
//! shaping, update lane of a heartbeat, bundle module health, ids, presence. D1, R2, hono, zod schemas and the
//! scrub regexes of `adminAudit` stay in TS. Answers that are JSON travel as text and the host `JSON.parse`s them, so
//! key order of integer-like names is the host's own.

use crate::js::js_num_str;
use crate::json::{self, Json};

/// `/^[A-Za-z0-9._-]{1,64}$/`.
fn is_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `/^[A-Za-z0-9_]{1,64}$/`.
fn is_count_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A JS array index key (`"0"`, `"17"`, no leading zero, below 2^32 - 1): `Object.entries` lists these first, ascending.
fn array_index(k: &str) -> Option<u64> {
    let ok = !k.is_empty()
        && k.len() <= 10
        && k.bytes().all(|b| b.is_ascii_digit())
        && (k == "0" || !k.starts_with('0'));
    ok.then(|| k.parse::<u64>().ok())
        .flatten()
        .filter(|n| *n < 4_294_967_295)
}

/// The own enumerable entries of a JSON object as `Object.entries(JSON.parse(..))` lists them: a repeated key keeps its first
/// place with the last value, array-index keys come first in ascending order.
fn entries(v: &Json) -> Vec<(&str, &Json)> {
    let Json::Obj(kv) = v else { return Vec::new() };
    let mut out: Vec<(&str, &Json)> = Vec::new();
    for (k, val) in kv {
        match out.iter_mut().find(|(ek, _)| ek == k) {
            Some(slot) => slot.1 = val,
            None => out.push((k, val)),
        }
    }
    let mut idx: Vec<(u64, (&str, &Json))> = out
        .iter()
        .filter_map(|e| array_index(e.0).map(|n| (n, *e)))
        .collect();
    idx.sort_by_key(|e| e.0);
    let rest = out.iter().filter(|e| array_index(e.0).is_none()).copied();
    idx.into_iter().map(|e| e.1).chain(rest).collect()
}

/// `JSON.stringify` of a string.
fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn finite(v: Option<&Json>) -> Option<f64> {
    match v {
        Some(Json::Num(n)) if n.is_finite() => Some(*n),
        _ => None,
    }
}

const MIGRATE_STATES: [&str; 5] = ["dry_run_ok", "running", "done", "failed", "partial"];

/// One module's outcome: a known state word and numeric counts; `None` when it carries neither state nor counts.
fn outcome(v: Option<&Json>) -> Option<String> {
    let v = v?;
    if !matches!(v, Json::Obj(_) | Json::Arr(_)) {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    let state = match v.get("state") {
        Some(Json::Str(s)) if MIGRATE_STATES.contains(&s.as_str()) => Some(s.as_str()),
        _ => None,
    };
    if let Some(s) = state {
        parts.push(format!("\"state\":{}", quote(s)));
    }
    if let Some(Json::Bool(b)) = v.get("dry_run") {
        parts.push(format!("\"dry_run\":{b}"));
    }
    if let Some(n) = finite(v.get("at")) {
        parts.push(format!("\"at\":{}", js_num_str(n)));
    }
    let mut counts: Vec<String> = Vec::new();
    if let Some(c @ Json::Obj(_)) = v.get("counts") {
        for (k, n) in entries(c).into_iter().take(32) {
            if let (true, true, Some(n)) = (is_count_name(k), k != "__proto__", finite(Some(n))) {
                counts.push(format!("{}:{}", quote(k), js_num_str(n)));
            }
        }
    }
    parts.push(format!("\"counts\":{{{}}}", counts.join(",")));
    (state.is_some() || !counts.is_empty()).then(|| parts.join(","))
}

/// The answer of a migrate command as RT sees it (JSON text), or `""` for none.
pub(crate) fn migrate(kind: &str, output: &str) -> String {
    let Some(p @ Json::Obj(_)) = json::parse(output) else {
        return String::new();
    };
    if kind == "migrate.run" {
        let Some(o) = outcome(p.get("result")) else {
            return String::new();
        };
        return match p.get("module") {
            Some(Json::Str(m)) if is_count_name(m) => format!("{{\"module\":{},{o}}}", quote(m)),
            _ => format!("{{{o}}}"),
        };
    }
    if let ("migrate.status", Some(m @ Json::Obj(_))) = (kind, p.get("modules")) {
        let mods: Vec<String> = entries(m)
            .into_iter()
            .take(16)
            .filter(|(k, _)| is_count_name(k) && *k != "__proto__")
            .filter_map(|(k, v)| outcome(Some(v)).map(|o| format!("{}:{{{o}}}", quote(k))))
            .collect();
        return format!("{{\"modules\":{{{}}}}}", mods.join(","));
    }
    String::new()
}

/// What RT sees of a `collect_diagnostics` answer (JSON text).
pub(crate) fn diag(output: &str, ok: bool) -> String {
    let failed = "{\"status\":\"upload_failed\"}".to_string();
    let Some(parsed) = json::parse(output) else {
        return failed;
    };
    let up = match parsed.get("uploaded") {
        Some(u @ (Json::Obj(_) | Json::Arr(_))) if ok => u,
        _ => return failed,
    };
    let id = match up.get("id") {
        Some(Json::Str(s)) if is_id(s) => quote(s),
        _ => "null".into(),
    };
    let size = finite(up.get("size")).map_or("null".into(), js_num_str);
    let sha = match up.get("sha256") {
        Some(Json::Str(s)) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => quote(s),
        _ => "null".into(),
    };
    format!(
        "{{\"status\":\"uploaded\",\"bundle\":{{\"id\":{id},\"size\":{size},\"sha256\":{sha}}}}}"
    )
}

/// `/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]{1,40})?$/`.
fn is_pin(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    for dots in 0..3 {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
        if dots < 2 {
            if b.get(i) != Some(&b'.') {
                return false;
            }
            i += 1;
        }
    }
    if i == b.len() {
        return true;
    }
    let tail = &b[i + 1..];
    matches!(b[i], b'-' | b'+')
        && (1..=40).contains(&tail.len())
        && tail
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
}

/// The update lane a reinstall follows: `channel\npinned_version` (empty pin for none).
pub(crate) fn lane(heartbeat: &str) -> String {
    let hb = json::parse(heartbeat);
    let channel = match hb.as_ref().and_then(|h| h.get("channel")) {
        Some(Json::Str(s)) if s == "canary" => "canary",
        _ => "stable",
    };
    let pin = match hb.as_ref().and_then(|h| h.get("update_pin")) {
        Some(Json::Str(s)) if is_pin(s) => s.as_str(),
        _ => "",
    };
    format!("{channel}\n{pin}")
}

/// Module health of a bundle: `unreadable(0|1)\n[{module,health}...]` from the bundle's config text, the agent's
/// heartbeat JSON and whether the agent is known.
pub(crate) fn bundle(config: &str, heartbeat: &str, agent: bool) -> String {
    let mut unreadable = false;
    let mut names: Vec<String> = Vec::new();
    if !config.is_empty() {
        match json::parse(config) {
            None => unreadable = true,
            Some(c) => {
                if let Some(m @ Json::Obj(_)) = c.get("modules") {
                    names = entries(m).into_iter().map(|e| e.0.to_string()).collect();
                }
            }
        }
    }
    let mut reported: Vec<(String, String)> = Vec::new();
    if let Some(Json::Arr(list)) = json::parse(heartbeat)
        .as_ref()
        .and_then(|h| h.get("modules"))
    {
        for m in list {
            if let (Some(Json::Str(n)), Some(Json::Str(s))) = (m.get("name"), m.get("state")) {
                match reported.iter_mut().find(|r| &r.0 == n) {
                    Some(slot) => slot.1 = s.clone(),
                    None => reported.push((n.clone(), s.clone())),
                }
            }
        }
    }
    let requested = names.len();
    for (n, _) in &reported {
        if !names[..requested].contains(n) {
            names.push(n.clone());
        }
    }
    let rows: Vec<String> = names
        .iter()
        .map(|n| {
            let health = reported.iter().find(|r| &r.0 == n).map_or(
                if agent {
                    "not_reported"
                } else {
                    "not_enrolled"
                },
                |r| r.1.as_str(),
            );
            format!("{{\"module\":{},\"health\":{}}}", quote(n), quote(health))
        })
        .collect();
    format!("{}\n[{}]", u8::from(unreadable), rows.join(","))
}

fn has(csv: &str, item: &str) -> bool {
    csv.split(',').any(|k| k == item)
}

/// Whether RT may queue `kind`: `command_not_allowed`, `secret_not_allowed` or the kind's class (`verb`, `pda`, `plain`).
pub(crate) fn cmdkind(a: &[&str]) -> String {
    let [kind, has_secret, allowed, secret_kinds, verbs, pda] = a else {
        return String::new();
    };
    if !has(allowed, kind) {
        "command_not_allowed"
    } else if *has_secret == "1" && !has(secret_kinds, kind) {
        "secret_not_allowed"
    } else if has(verbs, kind) {
        "verb"
    } else if kind == pda {
        "pda"
    } else {
        "plain"
    }
    .into()
}

/// The status word of a command: `rt` (queued/leased/succeeded/failed/expired) or `admin` (pending/delivered/done/failed/expired).
/// Absent timestamps arrive as `""`; a malformed frame answers `""` and the host denies.
pub(crate) fn status(a: &[&str]) -> String {
    let [mode, result_at, result_ok, delivered_at, expires_at, now] = a else {
        return String::new();
    };
    let words = match *mode {
        "rt" => ["succeeded", "failed", "leased", "expired", "queued"],
        "admin" => ["done", "failed", "delivered", "expired", "pending"],
        _ => return String::new(),
    };
    let (Ok(exp), Ok(now)) = (expires_at.parse::<f64>(), now.parse::<f64>()) else {
        return String::new();
    };
    let w = if !result_at.is_empty() {
        if *result_ok == "1" {
            words[0]
        } else {
            words[1]
        }
    } else if !delivered_at.is_empty() {
        words[2]
    } else if exp <= now {
        words[3]
    } else {
        words[4]
    };
    w.into()
}

/// `isOnline`: seen within three heartbeats (PROTOCOL section 3); `""` for a malformed frame.
fn online(last: &str, secs: &str, now: &str) -> String {
    if last.is_empty() {
        return "0".into();
    }
    match (last.parse::<f64>(), secs.parse::<f64>(), now.parse::<f64>()) {
        (Ok(l), Ok(s), Ok(n)) => u8::from(n - l <= 3.0 * s).to_string(),
        _ => String::new(),
    }
}

pub(crate) fn run(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    match g(0) {
        "migrate" => migrate(g(1), g(2)),
        "diag" => diag(g(1), g(2) == "1"),
        "lane" => lane(g(1)),
        "bundle" => bundle(g(1), g(2), g(3) == "1"),
        "cmdkind" => cmdkind(a.get(1..).unwrap_or_default()),
        "status" => status(a.get(1..).unwrap_or_default()),
        "online" => online(g(1), g(2), g(3)),
        "id" => u8::from(is_id(g(1))).to_string(),
        "size" => match (g(1).parse::<f64>(), g(2).parse::<f64>()) {
            (Ok(n), Ok(max)) => if n > max { "too_large" } else { "ok" }.into(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_counts_follow_js_entry_order() {
        let out = migrate(
            "migrate.run",
            r#"{"result":{"counts":{"b":1,"2":2,"1":3,"a":4,"__proto__":5,"1":9}}}"#,
        );
        assert_eq!(out, r#"{"counts":{"1":9,"2":2,"b":1,"a":4}}"#);
        assert_eq!(
            migrate("migrate.run", r#"{"result":{"state":"weird"}}"#),
            ""
        );
        assert_eq!(migrate("migrate.run", "nope"), "");
        assert_eq!(migrate("update_now", r#"{"result":{"state":"done"}}"#), "");
        assert_eq!(
            migrate("migrate.status", r#"{"modules":{}}"#),
            r#"{"modules":{}}"#
        );
        assert_eq!(migrate("migrate.status", r#"{"modules":[]}"#), "");
    }

    #[test]
    fn diag_shapes() {
        let sha = "ab".repeat(32);
        let ok = format!(r#"{{"uploaded":{{"id":"b.zip","size":12,"sha256":"{sha}"}}}}"#);
        assert_eq!(
            diag(&ok, true),
            format!(
                r#"{{"status":"uploaded","bundle":{{"id":"b.zip","size":12,"sha256":"{sha}"}}}}"#
            )
        );
        assert_eq!(diag(&ok, false), r#"{"status":"upload_failed"}"#);
        assert_eq!(diag("[]", true), r#"{"status":"upload_failed"}"#);
        assert_eq!(
            diag(r#"{"uploaded":{}}"#, true),
            r#"{"status":"uploaded","bundle":{"id":null,"size":null,"sha256":null}}"#
        );
    }

    #[test]
    fn lane_and_pin() {
        assert_eq!(
            lane(r#"{"channel":"canary","update_pin":"1.2.3-rc.1"}"#),
            "canary\n1.2.3-rc.1"
        );
        assert_eq!(lane(r#"{"update_pin":"1.2"}"#), "stable\n");
        assert_eq!(lane(r#"{"update_pin":"1.2.3+b5"}"#), "stable\n1.2.3+b5");
        assert_eq!(lane(r#"{"update_pin":"1.2.3-rc.1+b5"}"#), "stable\n");
        assert_eq!(lane("null"), "stable\n");
        assert!(!is_pin("1.2.3-"));
        assert!(!is_pin(&format!("1.2.3-{}", "x".repeat(41))));
        assert!(is_pin("10.20.30"));
    }

    #[test]
    fn bundle_health() {
        let out = bundle(
            r#"{"modules":{"a":{}}}"#,
            r#"{"modules":[{"name":"b","state":"running"},{"name":"a","state":"x"},{"name":"b","state":"y"},5]}"#,
            true,
        );
        assert_eq!(
            out,
            "0\n[{\"module\":\"a\",\"health\":\"x\"},{\"module\":\"b\",\"health\":\"y\"}]"
        );
        assert_eq!(bundle("{bad", "null", false), "1\n[]");
        assert_eq!(bundle("", "null", false), "0\n[]");
        assert_eq!(
            bundle(r#"{"modules":{"q":1}}"#, "null", false),
            "0\n[{\"module\":\"q\",\"health\":\"not_enrolled\"}]"
        );
    }

    #[test]
    fn kind_status_online() {
        let k = |kind: &str, s: &str| {
            cmdkind(&[kind, s, "a,b,pda.enroll,v", "pda.enroll", "v", "pda.enroll"])
        };
        assert_eq!(k("x", "0"), "command_not_allowed");
        assert_eq!(k("", "0"), "command_not_allowed");
        assert_eq!(k("a", "1"), "secret_not_allowed");
        assert_eq!(k("pda.enroll", "1"), "pda");
        assert_eq!(k("v", "0"), "verb");
        assert_eq!(k("b", "0"), "plain");
        assert_eq!(status(&["rt", "", "", "", "10", "10"]), "expired");
        assert_eq!(status(&["rt", "", "", "", "11", "10"]), "queued");
        assert_eq!(status(&["admin", "", "", "5", "1", "10"]), "delivered");
        assert_eq!(status(&["admin", "9", "1", "5", "1", "10"]), "done");
        assert_eq!(status(&["rt", "9", "0", "", "1", "10"]), "failed");
        assert_eq!(status(&["x", "", "", "", "1", "1"]), "");
        assert_eq!(online("", "30", "100"), "0");
        assert_eq!(online("10", "30", "100"), "1");
        assert_eq!(online("9", "30", "100"), "0");
        assert_eq!(run(&["id", "a.b"]), "1");
        assert_eq!(run(&["id", "a b"]), "0");
        assert_eq!(run(&["size", "11", "10"]), "too_large");
    }
}
