//! The small TOML subset `oracle-ignore.toml` uses: comments, `[[section]]` array-of-table
//! headers, and `key = value` with basic/literal strings, integers, booleans and (possibly
//! multi-line) arrays of those. Anything else is an error.

use std::collections::BTreeMap;

use crate::error::Error;

/// A value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A string.
    Str(String),
    /// An integer.
    Int(i64),
    /// A boolean.
    Bool(bool),
    /// An array.
    Arr(Vec<Item>),
}

/// One `[[name]]` entry: its name, header line and keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Section name.
    pub name: String,
    /// 1-based line of the header.
    pub line: usize,
    /// Keys.
    pub keys: BTreeMap<String, Item>,
}

/// Parses `text` into its entries.
pub fn parse(text: &str) -> Result<Vec<Entry>, Error> {
    let mut out: Vec<Entry> = Vec::new();
    let mut pending: Option<(usize, String, String)> = None;
    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let line = strip_comment(raw);
        if let Some((start, key, mut acc)) = pending.take() {
            acc.push(' ');
            acc.push_str(line.trim());
            if balanced(&acc) {
                put(&mut out, start, key, &acc)?;
            } else {
                pending = Some((start, key, acc));
            }
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("[[") {
            let name = rest
                .strip_suffix("]]")
                .ok_or_else(|| err(line_no, "unclosed [[section]]"))?
                .trim();
            if name.is_empty() {
                return Err(err(line_no, "empty section name"));
            }
            out.push(Entry {
                name: name.to_owned(),
                line: line_no,
                keys: BTreeMap::new(),
            });
            continue;
        }
        if t.starts_with('[') {
            return Err(err(line_no, "only [[section]] headers are supported"));
        }
        let (k, v) = t
            .split_once('=')
            .ok_or_else(|| err(line_no, "expected key = value"))?;
        let key = k.trim().trim_matches('"').to_owned();
        if key.is_empty() {
            return Err(err(line_no, "empty key"));
        }
        let v = v.trim().to_owned();
        if balanced(&v) {
            put(&mut out, line_no, key, &v)?;
        } else {
            pending = Some((line_no, key, v));
        }
    }
    if let Some((start, _, _)) = pending {
        return Err(err(start, "unclosed array"));
    }
    Ok(out)
}

fn err(line: usize, msg: &str) -> Error {
    Error::new(format!("rules line {line}: {msg}"))
}

fn put(out: &mut [Entry], line: usize, key: String, v: &str) -> Result<(), Error> {
    let entry = out
        .last_mut()
        .ok_or_else(|| err(line, "key outside a [[section]]"))?;
    let (item, rest) = value(v.trim(), line)?;
    if !rest.trim().is_empty() {
        return Err(err(line, "unexpected text after the value"));
    }
    if entry.keys.insert(key.clone(), item).is_some() {
        return Err(err(line, &format!("duplicate key '{key}'")));
    }
    Ok(())
}

/// Removes a `#` comment that is not inside a string.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' => return &line[..i],
            None => {}
        }
    }
    line
}

/// True when every `[` outside strings is closed.
fn balanced(v: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in v.chars() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '[' => depth += 1,
            None if c == ']' => depth -= 1,
            None => {}
        }
    }
    depth <= 0 && quote.is_none()
}

/// One value at the start of `s`, and the text after it.
fn value(s: &str, line: usize) -> Result<(Item, &str), Error> {
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Ok((Item::Str(out), &rest[i + 1..])),
                '\\' => match chars.next().map(|(_, e)| e) {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    _ => return Err(err(line, "unsupported escape")),
                },
                _ => out.push(c),
            }
        }
        return Err(err(line, "unclosed string"));
    }
    if let Some(rest) = s.strip_prefix('\'') {
        let end = rest
            .find('\'')
            .ok_or_else(|| err(line, "unclosed string"))?;
        return Ok((Item::Str(rest[..end].to_owned()), &rest[end + 1..]));
    }
    if let Some(mut rest) = s.strip_prefix('[') {
        let mut items = Vec::new();
        loop {
            rest = rest.trim_start();
            if let Some(r) = rest.strip_prefix(']') {
                return Ok((Item::Arr(items), r));
            }
            let (item, r) = value(rest, line)?;
            items.push(item);
            rest = r.trim_start();
            if let Some(r) = rest.strip_prefix(',') {
                rest = r;
            } else if !rest.starts_with(']') {
                return Err(err(line, "expected ',' or ']' in an array"));
            }
        }
    }
    let end = s
        .find(|c: char| c == ',' || c == ']' || c.is_whitespace())
        .unwrap_or(s.len());
    let word = &s[..end];
    let item = match word {
        "true" => Item::Bool(true),
        "false" => Item::Bool(false),
        _ => Item::Int(
            word.replace('_', "")
                .parse()
                .map_err(|_| err(line, &format!("unsupported value '{word}'")))?,
        ),
    };
    Ok((item, &s[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_strings_arrays_and_comments() {
        let doc = "# head\n[[remap]]\nmatch = [\"CheckNo\", # first\n  'TrnSeq']\nreason = \"ids # differ\" # tail\n[[round]]\ndecdiv = 100\non = true\n";
        let e = parse(doc).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(
            e[0].keys["match"],
            Item::Arr(vec![
                Item::Str("CheckNo".into()),
                Item::Str("TrnSeq".into())
            ])
        );
        assert_eq!(e[0].keys["reason"], Item::Str("ids # differ".into()));
        assert_eq!(e[1].keys["decdiv"], Item::Int(100));
        assert_eq!(e[1].keys["on"], Item::Bool(true));
    }

    #[test]
    fn rejects_what_it_does_not_know() {
        assert!(parse("[table]\n").is_err());
        assert!(parse("a = 1\n").is_err());
        assert!(parse("[[x]]\na = 1\na = 2\n").is_err());
        assert!(parse("[[x]]\na = [1, 2\n").is_err());
        assert!(parse("[[x]]\na = 1.5\n").is_err());
    }
}
