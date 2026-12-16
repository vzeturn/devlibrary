//! A strict JSON reader with the grammar of `JSON.parse` (RFC 8259), for request bodies the host has not parsed.
//!
//! Strings are UTF-16 (a lone surrogate escape is a legal JSON string and a legal JS one), numbers are f64 (`1e400` is
//! Infinity, as in JS). Duplicate keys are kept and `get` takes the last, like `JSON.parse`. Nesting beyond `MAX_DEPTH`
//! (JS fails at some engine stack depth, far above any body this hub takes) reads as invalid.

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u16>),
    Arr(Vec<Val>),
    Obj(Vec<(String, Val)>),
}

impl Val {
    /// The last own property `key` of an object.
    pub(crate) fn get(&self, key: &str) -> Option<&Val> {
        match self {
            Val::Obj(kv) => kv.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Deliberate divergence from V8 JSON.parse (RT-3590 A1, ADR 0020): deeper nesting is invalid_json, never a stack overflow.
const MAX_DEPTH: u32 = 1000;

type R<T> = Result<T, ()>;

/// The value of `text`, or `None` where `JSON.parse` throws.
pub(crate) fn parse(text: &str) -> Option<Val> {
    let mut p = P { s: text.as_bytes(), i: 0, depth: 0 };
    let v = p.value().ok()?;
    p.ws();
    (p.i == p.s.len()).then_some(v)
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
    depth: u32,
}

impl P<'_> {
    fn ws(&mut self) {
        while matches!(self.s.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, lit: &str) -> bool {
        let ok = self.s[self.i..].starts_with(lit.as_bytes());
        if ok {
            self.i += lit.len();
        }
        ok
    }
    fn value(&mut self) -> R<Val> {
        self.ws();
        match self.peek().ok_or(())? {
            b'n' => self.eat("null").then_some(Val::Null).ok_or(()),
            b't' => self.eat("true").then_some(Val::Bool(true)).ok_or(()),
            b'f' => self.eat("false").then_some(Val::Bool(false)).ok_or(()),
            b'"' => self.string().map(Val::Str),
            b'[' => self.nested(|p| {
                let mut out = Vec::new();
                p.ws();
                if p.eat("]") {
                    return Ok(Val::Arr(out));
                }
                loop {
                    out.push(p.value()?);
                    p.ws();
                    if p.eat("]") {
                        return Ok(Val::Arr(out));
                    }
                    if !p.eat(",") {
                        return Err(());
                    }
                }
            }),
            b'{' => self.nested(|p| {
                let mut out = Vec::new();
                p.ws();
                if p.eat("}") {
                    return Ok(Val::Obj(out));
                }
                loop {
                    p.ws();
                    if p.peek() != Some(b'"') {
                        return Err(());
                    }
                    let k = String::from_utf16_lossy(&p.string()?);
                    p.ws();
                    if !p.eat(":") {
                        return Err(());
                    }
                    out.push((k, p.value()?));
                    p.ws();
                    if p.eat("}") {
                        return Ok(Val::Obj(out));
                    }
                    if !p.eat(",") {
                        return Err(());
                    }
                }
            }),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(()),
        }
    }
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> R<Val>) -> R<Val> {
        self.i += 1;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(());
        }
        let v = f(self);
        self.depth -= 1;
        v
    }
    fn digits(&mut self) -> usize {
        let from = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i - from
    }
    /// `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`
    fn number(&mut self) -> R<Val> {
        let from = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(()),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if self.digits() == 0 {
                return Err(());
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return Err(());
            }
        }
        let n: f64 = std::str::from_utf8(&self.s[from..self.i]).map_err(|_| ())?.parse().map_err(|_| ())?;
        Ok(Val::Num(n))
    }
    fn hex4(&mut self) -> R<u32> {
        let h = self.s.get(self.i..self.i + 4).ok_or(())?;
        let mut n = 0;
        for &b in h {
            n = n * 16 + (b as char).to_digit(16).ok_or(())?;
        }
        self.i += 4;
        Ok(n)
    }
    fn string(&mut self) -> R<Vec<u16>> {
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let from = self.i;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.i += 1;
            }
            // The input is a &str and the run stops at ASCII bytes, so it is valid UTF-8.
            out.extend(std::str::from_utf8(&self.s[from..self.i]).map_err(|_| ())?.encode_utf16());
            match self.peek().ok_or(())? {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let e = self.peek().ok_or(())?;
                    self.i += 1;
                    match e {
                        b'"' => out.push(0x22),
                        b'\\' => out.push(0x5c),
                        b'/' => out.push(0x2f),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(10),
                        b'r' => out.push(13),
                        b't' => out.push(9),
                        b'u' => out.push(self.hex4()? as u16),
                        _ => return Err(()),
                    }
                }
                _ => return Err(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_limit_is_pinned_at_the_boundary() {
        let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert_eq!(MAX_DEPTH, 1000);
        assert!(parse(&nest(MAX_DEPTH as usize)).is_some());
        assert!(parse(&nest(MAX_DEPTH as usize + 1)).is_none());
    }

    #[test]
    fn follows_json_parse_grammar() {
        for bad in ["", " ", "{", "[1,]", "{\"a\":1,}", "01", "+1", ".5", "1.", "1e", "0x1", "NaN", "'a'", "\"a\nb\"", "{} x", "\u{feff}{}", "\"\\q\"", "\"\\u12\"", "{a:1}"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        for ok in ["{}", " [1, 2.5e+3, -0, true, null] ", "\"\\u00e9\"", "-0.0e-0"] {
            assert!(parse(ok).is_some(), "{ok:?}");
        }
    }

    #[test]
    fn holds_what_js_holds() {
        assert_eq!(parse("1e400"), Some(Val::Num(f64::INFINITY)));
        assert_eq!(parse("\"\\ud800\""), Some(Val::Str(vec![0xd800])));
        assert_eq!(parse("\"\\ud83c\\udfe8\""), Some(Val::Str("\u{1F3E8}".encode_utf16().collect())));
        assert!(parse(&"[".repeat(900)).is_none(), "unterminated");
        assert!(parse(&format!("{}{}", "[".repeat(1001), "]".repeat(1001))).is_none());
        assert!(parse(&format!("{}{}", "[".repeat(150), "]".repeat(150))).is_some());
    }

    #[test]
    fn last_duplicate_wins() {
        let v = parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(v.get("a"), Some(&Val::Num(2.0)));
    }
}
