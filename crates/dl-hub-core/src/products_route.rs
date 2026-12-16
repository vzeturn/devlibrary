//! RT-3590 slice 10: the decisions of `routes/products.ts`, `routes/bench.ts` and `routes/deploy.ts`, plus the zod
//! validation (`domain/schemas.ts` `productName` and the two body schemas) behind them.
//!
//! One packed op per request; the host keeps D1 and the Response. Answers (first line `TAG\tfield...`, body after the first newline):
//! `E status code extra-json` the old `HttpError`, `V` + body the validated input, `W status name value...` a Response
//! (headers as name/value pairs; the body follows the newline, no newline means the host has it).

use crate::strict_json::{self as sj, Val};

const NAME_RULE: &str = "lowercase letters, digits and - only";
const ID_RULE: &str = "letters, digits, . _ - only";
const MAIN: [u16; 4] = [b'm' as u16, b'a' as u16, b'i' as u16, b'n' as u16];
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

pub(crate) fn run(p: &[&str]) -> String {
    match p {
        ["enroll", product, body] => enroll(product, body),
        ["status", body] => status(body),
        ["bench", found] => bench(*found == "1"),
        ["deploy", nonce, template, labels, suffixes, safe, boot, irm] => deploy(nonce, [template, labels, suffixes, safe, boot, irm]),
        _ => String::new(),
    }
}

/// A JSON string body; a lone surrogate stays an escape so the host's JSON.parse rebuilds the same string.
fn esc(s: &[u16]) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in char::decode_utf16(s.iter().copied()) {
        match c {
            Ok('"') => o.push_str("\\\""),
            Ok('\\') => o.push_str("\\\\"),
            Ok(c) if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            Ok(c) => o.push(c),
            Err(e) => o.push_str(&format!("\\u{:04x}", e.unpaired_surrogate())),
        }
    }
    o
}

fn plain(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn error(status: u16, code: &str, issues: &[String]) -> String {
    let extra = if issues.is_empty() {
        "{}".to_string()
    } else {
        let list: Vec<String> = issues.iter().map(|i| format!("\"{}\"", esc(&plain(i)))).collect();
        format!("{{\"issues\":[{}]}}", list.join(","))
    };
    format!("E\t{status}\t{code}\t{extra}")
}

fn invalid_body(issues: &[String]) -> String {
    error(400, "invalid_body", issues)
}

fn kind(v: &Val) -> &'static str {
    match v {
        Val::Null => "null",
        Val::Bool(_) => "boolean",
        Val::Num(n) if n.is_infinite() => if *n > 0.0 { "Infinity" } else { "-Infinity" },
        Val::Num(_) => "number",
        Val::Str(_) => "string",
        Val::Arr(_) => "array",
        Val::Obj(_) => "object",
    }
}

/// zod counts code points (an astral character is one), not UTF-16 units.
fn units(s: &[u16]) -> usize {
    char::decode_utf16(s.iter().copied()).count()
}

fn type_issue(path: &str, want: &str, got: &str) -> String {
    format!("{path}: Invalid input: expected {want}, received {got}")
}

/// `^[A-Za-z0-9._-]{1,64}$` (no trailing newline allowed, like JS).
fn is_id(s: &[u16]) -> bool {
    (1..=64).contains(&s.len()) && s.iter().all(|&u| u8::try_from(u).is_ok_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
}

/// `^[a-z][a-z0-9-]{1,31}$`.
fn is_product(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=32).contains(&b.len()) && b[0].is_ascii_lowercase() && b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// A string field: the type issue, or `None` with the value for the caller's own checks.
fn string<'a>(o: &'a Val, key: &str, issues: &mut Vec<String>) -> Option<&'a [u16]> {
    match o.get(key) {
        Some(Val::Str(s)) => Some(s),
        Some(v) => {
            issues.push(type_issue(key, "string", kind(v)));
            None
        }
        None => {
            issues.push(type_issue(key, "string", "undefined"));
            None
        }
    }
}

fn root(parsed: Option<Val>) -> Result<Val, String> {
    match parsed {
        None => Err(error(400, "invalid_json", &[])),
        Some(v @ Val::Obj(_)) => Ok(v),
        Some(v) => Err(invalid_body(&[type_issue("(root)", "object", kind(&v))])),
    }
}

fn enroll(product: &str, body: &str) -> String {
    if !is_product(product) {
        return invalid_body(&[format!("(root): {NAME_RULE}")]);
    }
    let o = match root(sj::parse(body)) {
        Ok(v) => v,
        Err(a) => return a,
    };
    let mut issues = Vec::new();
    let external = string(&o, "external_id", &mut issues).filter(|s| {
        let ok = is_id(s);
        if !ok {
            issues.push(format!("external_id: {ID_RULE}"));
        }
        ok
    });
    let name = string(&o, "name", &mut issues).filter(|s| {
        let n = units(s);
        if n < 1 {
            issues.push("name: Too small: expected string to have >=1 characters".into());
        } else if n > 200 {
            issues.push("name: Too big: expected string to have <=200 characters".into());
        }
        (1..=200).contains(&n)
    });
    let site = match o.get("site_id") {
        None => Some(&MAIN[..]),
        Some(_) => string(&o, "site_id", &mut issues).filter(|s| {
            let ok = is_id(s);
            if !ok {
                issues.push(format!("site_id: {ID_RULE}"));
            }
            ok
        }),
    };
    let ttl = match o.get("ttl_seconds") {
        None => Some(86400.0),
        Some(Val::Num(n)) => ttl(*n, &mut issues),
        Some(v) => {
            issues.push(type_issue("ttl_seconds", "number", kind(v)));
            None
        }
    };
    let demo = match o.get("demo") {
        None => Some(false),
        Some(Val::Bool(b)) => Some(*b),
        Some(v) => {
            issues.push(type_issue("demo", "boolean", kind(v)));
            None
        }
    };
    match (external, name, site, ttl, demo) {
        (Some(e), Some(n), Some(s), Some(t), Some(d)) if issues.is_empty() => format!(
            "V\n{{\"external_id\":\"{}\",\"name\":\"{}\",\"site_id\":\"{}\",\"ttl_seconds\":{},\"demo\":{}}}",
            esc(e),
            esc(n),
            esc(s),
            t as i64,
            d
        ),
        _ => invalid_body(&issues),
    }
}

/// `z.number().int().min(60).max(7 * 86400)`: a fraction stops at the int issue; a safe-int overflow adds to the range issues.
fn ttl(n: f64, issues: &mut Vec<String>) -> Option<f64> {
    let before = issues.len();
    if !n.is_finite() {
        issues.push(type_issue("ttl_seconds", "number", kind(&Val::Num(n))));
        return None;
    }
    if n.fract() != 0.0 {
        issues.push(type_issue("ttl_seconds", "int", "number"));
        return None;
    }
    if n > MAX_SAFE {
        issues.push("ttl_seconds: Too big: expected int to be <=9007199254740991".into());
    } else if n < -MAX_SAFE {
        issues.push("ttl_seconds: Too small: expected int to be >=-9007199254740991".into());
    }
    if n < 60.0 {
        issues.push("ttl_seconds: Too small: expected number to be >=60".into());
    } else if n > 604_800.0 {
        issues.push("ttl_seconds: Too big: expected number to be <=604800".into());
    }
    (issues.len() == before).then_some(n)
}

fn status(body: &str) -> String {
    let o = match root(sj::parse(body)) {
        Ok(v) => v,
        Err(a) => return a,
    };
    let mut issues = Vec::new();
    if let Some(code) = string(&o, "code", &mut issues) {
        let n = units(code);
        if n < 4 {
            issues.push("code: Too small: expected string to have >=4 characters".into());
        } else if n > 64 {
            issues.push("code: Too big: expected string to have <=64 characters".into());
        } else {
            return format!("V\n{}", String::from_utf16_lossy(code));
        }
    }
    invalid_body(&issues)
}

fn bench(found: bool) -> String {
    let head = "W\t".to_string() + if found { "200" } else { "404" } + "\tContent-Type\ttext/plain; charset=utf-8\tCache-Control\tno-store";
    if found {
        head
    } else {
        head + "\nWrite-Host \"[bench] This link is unknown, expired, revoked or used up: ask the hub admin for a new one.\" -ForegroundColor Red\n"
    }
}

fn deploy(nonce: &str, v: [&str; 6]) -> String {
    use crate::deploy_page::{BODY, S0, S1, S2, S3, STYLE};
    let [template, labels, suffixes, safe, boot, irm] = v;
    format!(
        "W\t200\tContent-Type\ttext/html; charset=UTF-8\tCache-Control\tno-store\tContent-Security-Policy\tdefault-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\tReferrer-Policy\tno-referrer\tX-Content-Type-Options\tnosniff\n<!doctype html>\n<html lang=\"vi\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\"><title>Cài DevLibrary Agent</title>\n<style>{STYLE}</style></head><body>{BODY}\n<script nonce=\"{nonce}\">var TEMPLATE={template};var LABELS={labels};var SUFFIXES={suffixes};{S0}{safe}{S1}{boot}{S2}{irm}{S3}</script>\n</body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enroll_body(b: &str) -> String {
        run(&["enroll", "einvoice", b])
    }

    #[test]
    fn mints_with_defaults() {
        assert_eq!(
            enroll_body(r#"{"external_id":"t1","name":"Hotel \"A\""}"#),
            "V\n{\"external_id\":\"t1\",\"name\":\"Hotel \\\"A\\\"\",\"site_id\":\"main\",\"ttl_seconds\":86400,\"demo\":false}"
        );
        assert!(enroll_body(r#"{"external_id":"a","name":"n","ttl_seconds":1e2,"demo":true}"#).contains("\"ttl_seconds\":100,\"demo\":true"));
    }

    #[test]
    fn reports_every_issue_in_shape_order() {
        assert_eq!(
            enroll_body(r#"{"external_id":"!","name":"","site_id":"!","ttl_seconds":1,"demo":3}"#),
            "E\t400\tinvalid_body\t{\"issues\":[\"external_id: letters, digits, . _ - only\",\"name: Too small: expected string to have >=1 characters\",\"site_id: letters, digits, . _ - only\",\"ttl_seconds: Too small: expected number to be >=60\",\"demo: Invalid input: expected boolean, received number\"]}"
        );
        assert!(enroll_body("{}").contains("external_id: Invalid input: expected string, received undefined\",\"name: Invalid input"));
        assert!(enroll_body("[]").contains("(root): Invalid input: expected object, received array"));
    }

    #[test]
    fn ttl_rules_match_zod() {
        let t = |n: &str| enroll_body(&format!(r#"{{"external_id":"a","name":"n","ttl_seconds":{n}}}"#));
        assert!(t("5.5").ends_with("expected int, received number\"]}"));
        assert!(t("9007199254740993").contains("<=9007199254740991\",\"ttl_seconds: Too big: expected number to be <=604800"));
        assert!(t("-1e21").contains(">=-9007199254740991\",\"ttl_seconds: Too small: expected number to be >=60"));
        assert!(t("60").starts_with("V\n") && t("604800").starts_with("V\n"));
        assert!(t("59").starts_with("E") && t("604801").starts_with("E"));
        assert!(t("1e400").ends_with("ttl_seconds: Invalid input: expected number, received Infinity\"]}"));
        assert!(t("-1e400").contains("received -Infinity"));
        assert_eq!(t("0120"), "E\t400\tinvalid_json\t{}");
    }

    #[test]
    fn lengths_count_code_points() {
        let n = |c: &str, k: usize| enroll_body(&format!(r#"{{"external_id":"a","name":"{}"}}"#, c.repeat(k)));
        assert!(n("\u{1F3E8}", 200).starts_with("V"));
        assert!(n("\u{1F3E8}", 201).contains("<=200 characters"));
    }

    #[test]
    fn lone_surrogates_are_kept_for_the_host() {
        assert!(enroll_body(r#"{"external_id":"a","name":"x\ud800y"}"#).contains(r#""name":"x\ud800y""#));
        assert!(enroll_body(r#"{"external_id":"a\ud800","name":"n"}"#).contains("external_id: letters"));
        assert_eq!(status(r#"{"code":"ab\ud800cd"}"#), "V\nab\u{fffd}cd");
        assert!(enroll_body(r#"{"external_id":"a","name":"x\ud83c\udfe8y"}"#).contains("x\u{1F3E8}y"));
    }

    #[test]
    fn product_and_status() {
        assert_eq!(run(&["enroll", "Einvoice", "x"]), "E\t400\tinvalid_body\t{\"issues\":[\"(root): lowercase letters, digits and - only\"]}");
        assert!(is_product("pms-site") && !is_product("a") && !is_product("-a") && !is_product(&"a".repeat(33)));
        assert_eq!(status(r#"{"code":"ab\ncd"}"#), "V\nab\ncd");
        assert!(status(r#"{"code":"abc"}"#).contains(">=4 characters"));
        assert!(status(&format!(r#"{{"code":"{}"}}"#, "a".repeat(65))).contains("<=64 characters"));
        assert!(status(r#"{"code":null}"#).contains("received null"));
        assert_eq!(status(""), "E\t400\tinvalid_json\t{}");
    }

    #[test]
    fn responses() {
        assert!(run(&["bench", "1"]).starts_with("W\t200\t") && !run(&["bench", "1"]).contains('\n'));
        assert!(run(&["bench", "0"]).starts_with("W\t404\t"));
        assert!(run(&["deploy", "abc", "\"t\"", "{}", "[]", "f", "\"b\"", "\"i\""]).contains("script-src 'nonce-abc';"));
        assert_eq!(run(&["nope"]), "");
    }
}
