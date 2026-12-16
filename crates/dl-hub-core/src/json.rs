//! A small JSON reader for survey documents the host serialised with `JSON.stringify` (so strictly
//! valid, keys unique, numbers finite). Anything malformed reads as `None`.

/// A parsed JSON value; objects keep the document's key order.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A number, as an f64 like JS.
    Num(f64),
    /// A string (a lone surrogate escape reads as U+FFFD).
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object, in document order.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// The own property `key` of an object (`None` for anything else or a missing key).
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(kv) => kv.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Nesting deeper than this reads as invalid. A deliberate divergence from V8 JSON.parse (RT-3590 A1, ADR 0020):
/// it bounds the recursive descent under wasm and hostile bodies; real payloads nest under 10.
const MAX_DEPTH: u32 = 200;

/// Parses a whole document.
pub fn parse(text: &str) -> Option<Json> {
    let mut p = P { s: text.as_bytes(), i: 0, depth: 0 };
    let v = p.value()?;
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
    fn eat(&mut self, lit: &str) -> bool {
        let ok = self.s[self.i..].starts_with(lit.as_bytes());
        if ok {
            self.i += lit.len();
        }
        ok
    }
    fn value(&mut self) -> Option<Json> {
        self.ws();
        match *self.s.get(self.i)? {
            b'n' => self.eat("null").then_some(Json::Null),
            b't' => self.eat("true").then_some(Json::Bool(true)),
            b'f' => self.eat("false").then_some(Json::Bool(false)),
            b'"' => self.string().map(Json::Str),
            b'[' => self.nested(|p| {
                let mut out = Vec::new();
                p.ws();
                if p.eat("]") {
                    return Some(Json::Arr(out));
                }
                loop {
                    out.push(p.value()?);
                    p.ws();
                    if p.eat("]") {
                        return Some(Json::Arr(out));
                    }
                    if !p.eat(",") {
                        return None;
                    }
                }
            }),
            b'{' => self.nested(|p| {
                let mut out = Vec::new();
                p.ws();
                if p.eat("}") {
                    return Some(Json::Obj(out));
                }
                loop {
                    p.ws();
                    let k = p.string()?;
                    p.ws();
                    if !p.eat(":") {
                        return None;
                    }
                    out.push((k, p.value()?));
                    p.ws();
                    if p.eat("}") {
                        return Some(Json::Obj(out));
                    }
                    if !p.eat(",") {
                        return None;
                    }
                }
            }),
            _ => self.number(),
        }
    }
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Option<Json>) -> Option<Json> {
        self.i += 1;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let v = f(self);
        self.depth -= 1;
        v
    }
    fn number(&mut self) -> Option<Json> {
        let from = self.i;
        while matches!(self.s.get(self.i), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[from..self.i]).ok()?.parse().ok().map(Json::Num)
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        if self.s.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let from = self.i;
            while !matches!(self.s.get(self.i)?, b'"' | b'\\') {
                self.i += 1;
            }
            out.push_str(std::str::from_utf8(&self.s[from..self.i]).ok()?);
            if self.s[self.i] == b'"' {
                self.i += 1;
                return Some(out);
            }
            self.i += 1;
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'"' | b'\\' | b'/' => out.push(char::from(c)),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hi = self.hex4()?;
                    let cp = if (0xD800..0xDC00).contains(&hi) && self.s[self.i..].starts_with(b"\\u") {
                        let save = self.i;
                        self.i += 2;
                        match self.hex4() {
                            Some(lo) if (0xDC00..0xE000).contains(&lo) => 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00),
                            _ => {
                                self.i = save;
                                hi
                            }
                        }
                    } else {
                        hi
                    };
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_documents() {
        let v = parse(r#" {"a":[1,-2.5e3,"x\u00e9\ud83d\ude00\n",null,true],"b":{}} "#).unwrap();
        assert_eq!(v.get("b"), Some(&Json::Obj(vec![])));
        assert_eq!(
            v.get("a"),
            Some(&Json::Arr(vec![
                Json::Num(1.0),
                Json::Num(-2500.0),
                Json::Str("x\u{e9}\u{1f600}\n".into()),
                Json::Null,
                Json::Bool(true)
            ]))
        );
        assert_eq!(parse("\"\\ud800\""), Some(Json::Str("\u{FFFD}".into())));
    }

    #[test]
    fn rejects_malformed() {
        for bad in ["", "{", "[1,]", "{\"a\"}", "tru", "\"x", "1 2", "[", "{\"a\":1,}", "\"\\x\"", "nul"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(&"[".repeat(300)), None);
    }

    #[test]
    fn nesting_limit_is_pinned_at_the_boundary() {
        let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert_eq!(MAX_DEPTH, 200);
        assert!(parse(&nest(MAX_DEPTH as usize)).is_some());
        assert_eq!(parse(&nest(MAX_DEPTH as usize + 1)), None);
    }
}
