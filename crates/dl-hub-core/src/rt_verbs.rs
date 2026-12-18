//! RT verb answers (RT-3590 slice 12, was `services/rtVerbs.ts`): the output cap and the exit code of a
//! command result. Redaction (`scrubText`) and the zod argument schemas stay in TS.
//!
//! Lengths are JS string lengths (UTF-16 units), so a cut lands where the old TS cut. A lone surrogate in the
//! input reaches wasm as U+FFFD (same length), which no real tool answer carries.

use crate::js::js_num_str;
use crate::json::{self, Json};

/// Longest `result_output` kept, in UTF-16 units.
const MAX_RESULT_OUTPUT: usize = 60_000;

/// The first `max` UTF-16 units of `units`, never ending inside a surrogate pair.
fn safe_prefix(units: &[u16], max: usize) -> &[u16] {
    let mut end = max.min(units.len());
    if end > 0 && (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    &units[..end]
}

/// JS `JSON.stringify` of a string, as UTF-16 units; `units` never holds a lone surrogate here.
fn json_str(units: &[u16]) -> Vec<u16> {
    let mut out: Vec<u16> = vec![u16::from(b'"')];
    for &u in units {
        let esc: Option<&str> = match u {
            0x22 => Some("\\\""),
            0x5c => Some("\\\\"),
            0x08 => Some("\\b"),
            0x0c => Some("\\f"),
            0x0a => Some("\\n"),
            0x0d => Some("\\r"),
            0x09 => Some("\\t"),
            _ => None,
        };
        match esc {
            Some(e) => out.extend(e.encode_utf16()),
            None if u < 0x20 => out.extend(format!("\\u{u:04x}").encode_utf16()),
            None => out.push(u),
        }
    }
    out.push(u16::from(b'"'));
    out
}

fn wrap(total: usize, head: &[u16]) -> Vec<u16> {
    let mut out: Vec<u16> = format!("{{\"truncated\":true,\"original_length\":{total},\"head\":")
        .encode_utf16()
        .collect();
    out.extend(json_str(head));
    out.push(u16::from(b'}'));
    out
}

/// At most `MAX_RESULT_OUTPUT` characters. A JSON answer that is too long becomes the valid object
/// `{truncated, original_length, head}` with the head cut on a character boundary.
pub(crate) fn cap_output(text: &str, is_json: bool) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX_RESULT_OUTPUT {
        return text.to_string();
    }
    let done = |u: &[u16]| String::from_utf16_lossy(u);
    if !is_json {
        return done(safe_prefix(&units, MAX_RESULT_OUTPUT));
    }
    let mut head = safe_prefix(&units, MAX_RESULT_OUTPUT - 1000);
    let mut out = wrap(units.len(), head);
    while out.len() > MAX_RESULT_OUTPUT && !head.is_empty() {
        let keep = (head
            .len()
            .saturating_sub(out.len() - MAX_RESULT_OUTPUT + 16))
        .max(1);
        head = safe_prefix(head, keep);
        out = wrap(units.len(), head);
    }
    done(&out)
}

/// A word character of JS `\b`: ASCII letter, digit, underscore.
fn is_word(b: Option<&u8>) -> bool {
    b.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// `/^[^\n]*: exit (-?\d{1,5})\b/` on `output`: the last `: exit N` of the first line that ends on a word boundary.
fn exit_in_first_line(output: &str) -> Option<String> {
    let line = output.split('\n').next().unwrap_or("").as_bytes();
    const KEY: &[u8] = b": exit ";
    if line.len() < KEY.len() {
        return None;
    }
    for at in (0..=line.len() - KEY.len()).rev() {
        if &line[at..at + KEY.len()] != KEY {
            continue;
        }
        let mut i = at + KEY.len();
        let start = i;
        if line.get(i) == Some(&b'-') {
            i += 1;
        }
        let digits = i;
        while line.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let n = i - digits;
        // Greedy up to 5 digits; backing off to fewer digits never lands on a boundary (a digit follows).
        if (1..=5).contains(&n) && !is_word(line.get(i)) {
            return Some(String::from_utf8_lossy(&line[start..i]).into_owned());
        }
    }
    None
}

/// The exit code of a verb answer: the answer's own integer `exit_code`, else the `: exit N` of its first line,
/// else 0 for a success and 1 for a failure. Answers the number as JS `String(n)`.
pub(crate) fn exit_code(output: &str, ok: bool) -> String {
    if let Some(Json::Obj(kv)) = json::parse(output) {
        // JSON.parse keeps the LAST of duplicate keys.
        if let Some((_, Json::Num(n))) = kv.iter().rev().find(|(k, _)| k == "exit_code")
            && n.is_finite()
            && n.fract() == 0.0
        {
            return js_num_str(*n);
        }
    }
    exit_in_first_line(output).unwrap_or_else(|| if ok { "0" } else { "1" }.to_string())
}

pub(crate) fn run(a: &[&str]) -> String {
    match a {
        ["cap", is_json, text] => cap_output(text, *is_json == "1"),
        ["exit", ok, output] => exit_code(output, *ok == "1"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_kept() {
        assert_eq!(cap_output("abc", true), "abc");
        assert_eq!(cap_output(&"a".repeat(60_000), false).len(), 60_000);
    }

    #[test]
    fn plain_cut_never_splits_a_pair() {
        let t = format!("{}{}", "a".repeat(59_999), "\u{1F600}");
        assert_eq!(cap_output(&t, false), "a".repeat(59_999));
    }

    #[test]
    fn json_cut_is_a_valid_object_within_the_cap() {
        let t = format!("\"{}\"", "\n".repeat(70_000));
        let out = cap_output(&t, true);
        assert!(out.encode_utf16().count() <= MAX_RESULT_OUTPUT);
        assert!(json::parse(&out).is_some());
        assert!(out.starts_with("{\"truncated\":true,\"original_length\":70002,\"head\":"));
    }

    #[test]
    fn exit_code_reads_own_integer_then_first_line_then_default() {
        assert_eq!(exit_code("{\"exit_code\":3}", true), "3");
        assert_eq!(exit_code("{\"exit_code\":2,\"exit_code\":9}", true), "9");
        assert_eq!(exit_code("{\"exit_code\":1.5}", false), "1");
        assert_eq!(exit_code("{\"exit_code\":1e2}", true), "100");
        assert_eq!(exit_code("tool: exit -12 x", true), "-12");
        assert_eq!(exit_code("a: exit 1: exit 2", true), "2");
        assert_eq!(exit_code("tool: exit 123456", true), "0");
        assert_eq!(exit_code("tool: exit 12a", false), "1");
        assert_eq!(exit_code("x\ntool: exit 5", true), "0");
        assert_eq!(exit_code("tool: exit 4é", true), "4");
        assert_eq!(exit_code("tool: exit 5\nmore: exit 6", false), "5");
    }

    #[test]
    fn run_dispatches() {
        assert_eq!(run(&["exit", "0", "plain"]), "1");
        assert_eq!(run(&["cap", "1", "x"]), "x");
        assert_eq!(run(&["nope"]), "");
    }
}
