//! The SQL pin tooling of RT-2055 R1: finds every SQL statement text a module crate ships,
//! hashes it, and compares the hashes with a committed pin file, so that folding the SQL into
//! the registry later is provably byte for byte.
//!
//! Three sources are pinned per module:
//! - `lit`: every string literal of the crate's non-test Rust sources that looks like SQL
//!   (a `concat!` of literals counts as one), evaluated like the compiler does (escapes,
//!   line continuations, raw strings), so a `format!` template is pinned as its template;
//! - `file`: every `.sql` asset and `proc`: every `CREATE PROCEDURE` block of a bundle;
//! - `variant`: the output of a statement builder for one input of its matrix, which the
//!   crate's own pin test produces by calling the builder.
//!
//! A pin file is tab-separated lines `kind id sha256 bytes`, sorted. The comparison is by
//! `(kind, sha256)` multiset, so moving a statement between files keeps its pin while any
//! change of text, or a new or missing statement, fails with the ids involved.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One SQL text found in a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// `lit`, `file`, `proc` or `variant`.
    pub kind: &'static str,
    /// Where it is: `path:line name`, a file name, a procedure name or a variant id.
    pub id: String,
    /// The text, as pinned (line endings normalised to `\n`).
    pub text: String,
}

impl Found {
    fn pin(&self) -> Pin {
        let text = self.text.replace("\r\n", "\n");
        Pin {
            kind: self.kind.to_owned(),
            id: self.id.clone(),
            sha256: crate::sha256_hex(text.as_bytes()),
            bytes: text.len(),
        }
    }
}

/// One line of a pin file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// Source kind.
    pub kind: String,
    /// Informative id.
    pub id: String,
    /// sha256 of the text.
    pub sha256: String,
    /// Length of the text.
    pub bytes: usize,
}

// ---- Rust literal scanner ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String, usize),
    Ident(String),
    Punct(char),
}

fn unescape(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut it = body.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('x') => {
                let h: String = (0..2).filter_map(|_| it.next()).collect();
                if let Some(ch) = u8::from_str_radix(&h, 16).ok().map(char::from) {
                    out.push(ch);
                }
            }
            Some('u') => {
                let mut h = String::new();
                if it.next() == Some('{') {
                    for d in it.by_ref() {
                        if d == '}' {
                            break;
                        }
                        if d != '_' {
                            h.push(d);
                        }
                    }
                }
                if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            // A backslash at the end of a line skips the newline and the next line's indent.
            Some('\n') => {
                while it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
            }
            Some('\r') => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                while it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
            }
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn tokenize(src: &str) -> Vec<Tok> {
    let b: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let (mut i, mut line) = (0usize, 1usize);
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
        } else if let Some((hashes, start)) = raw_open(&b, i) {
            // r"..", r#".."#, br#".."#: the body is verbatim.
            let (l0, mut j) = (line, start);
            let close: Vec<char> = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let mut body = String::new();
            while j < b.len() && b[j..].iter().take(close.len()).ne(close.iter()) {
                if b[j] == '\n' {
                    line += 1;
                }
                body.push(b[j]);
                j += 1;
            }
            i = j + close.len();
            if b[start.saturating_sub(hashes + 2)..start].first() != Some(&'b')
                && b.get(start.wrapping_sub(hashes + 2))
                    .is_none_or(|c| *c != 'b')
            {
                toks.push(Tok::Str(body, l0));
            }
        } else if c == '"' || (c == 'b' && b.get(i + 1) == Some(&'"')) {
            let is_bytes = c == 'b';
            i += if is_bytes { 2 } else { 1 };
            let (l0, mut body) = (line, String::new());
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' && i + 1 < b.len() {
                    body.push(b[i]);
                    i += 1;
                }
                if b[i] == '\n' {
                    line += 1;
                }
                body.push(b[i]);
                i += 1;
            }
            i += 1;
            if !is_bytes {
                toks.push(Tok::Str(unescape(&body), l0));
            }
        } else if c == '\'' {
            // A char literal ('a', '\n', '\'') or a lifetime ('a).
            if b.get(i + 1) == Some(&'\\') {
                i += 2;
                while i < b.len() && b[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if b.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else if c.is_alphabetic() || c == '_' {
            let s = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            toks.push(Tok::Ident(b[s..i].iter().collect()));
        } else {
            toks.push(Tok::Punct(c));
            i += 1;
        }
    }
    toks
}

/// If a raw string opens at `i` (`r"`, `r#"`, `br"`), the hash count and the body start.
fn raw_open(b: &[char], i: usize) -> Option<(usize, usize)> {
    let mut j = i;
    if b[j] == 'b' {
        j += 1;
    }
    if b.get(j) != Some(&'r') {
        return None;
    }
    // Not the tail of an identifier (`for"` never happens, but `bar"x"` must not match).
    if i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_') {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while b.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    (b.get(j) == Some(&'"')).then_some((hashes, j + 1))
}

/// Whether a string reads as SQL. Conservative on prose: a statement start needs another
/// upper-case word, a parameter or a bracket after it (so \`CREATE booking written\` is a
/// log line); text without a start needs three words and an upper-case clause word or a
/// parameter, a \`dbo.\`/\`sys.\` name or a \`\[dbo\]\` bracket.
pub fn looks_like_sql(s: &str) -> bool {
    const STARTS: [&str; 22] = [
        "SELECT", "INSERT", "UPDATE", "DELETE", "EXEC", "EXECUTE", "IF", "DECLARE", "SET", "WITH",
        "CREATE", "ALTER", "DROP", "BEGIN", "GRANT", "MERGE", "TRUNCATE", "USE", "ROLLBACK",
        "COMMIT", "REVOKE", "WAITFOR",
    ];
    const CLAUSES: [&str; 18] = [
        "FROM", "WHERE", "JOIN", "SELECT", "INSERT", "UPDATE", "DELETE", "VALUES", "ORDER",
        "GROUP", "EXEC", "EXECUTE", "DECLARE", "CROSS", "APPLY", "HAVING", "UNION", "INTO",
    ];
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.len() < 2 {
        return false;
    }
    let upper_word = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        w.len() >= 3 && w.bytes().all(|c| c.is_ascii_uppercase() || c == b'_')
    };
    let marker = |w: &str| {
        w.contains("@@")
            || w.contains('@') && w.bytes().any(|c| c.is_ascii_alphabetic())
            || w.contains('(')
            || w.starts_with('[')
    };
    let first = words[0];
    if STARTS.contains(&first) && words[1..].iter().any(|w| upper_word(w) || marker(w)) {
        return true;
    }
    if STARTS.iter().any(|k| first.eq_ignore_ascii_case(k))
        && words[1..]
            .iter()
            .any(|w| CLAUSES.iter().any(|c| w.eq_ignore_ascii_case(c)))
        && words.len() >= 4
    {
        return true;
    }
    words.len() >= 3
        && (words.iter().any(|w| CLAUSES.contains(w))
            || s.contains("dbo.")
            || s.contains("sys.")
            || s.contains("[dbo]")
            || words.iter().any(|w| {
                w.starts_with('@') && w.len() > 1 && w.as_bytes()[1].is_ascii_alphabetic()
            }))
}

/// The SQL literals of one Rust source, test modules cut off.
pub fn scan_rust(src: &str, file: &str) -> Vec<Found> {
    let src = cut_tests(src);
    let toks = tokenize(&src);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        // concat!("a", "b") is one text.
        if let (Tok::Ident(c), Some(Tok::Punct('!')), Some(Tok::Punct('('))) =
            (&toks[i], toks.get(i + 1), toks.get(i + 2))
            && c == "concat"
        {
            let mut j = i + 3;
            let (mut text, mut line, mut all) = (String::new(), 0, true);
            while j < toks.len() && toks[j] != Tok::Punct(')') {
                match &toks[j] {
                    Tok::Str(s, l) => {
                        if line == 0 {
                            line = *l;
                        }
                        text.push_str(s);
                    }
                    Tok::Punct(',') => {}
                    _ => all = false,
                }
                j += 1;
            }
            if all && line > 0 {
                push_lit(&mut out, file, &toks, i, line, text);
                i = j + 1;
                continue;
            }
        }
        if let Tok::Str(s, line) = &toks[i] {
            push_lit(&mut out, file, &toks, i, *line, s.clone());
        }
        i += 1;
    }
    out
}

fn push_lit(out: &mut Vec<Found>, file: &str, toks: &[Tok], at: usize, line: usize, text: String) {
    if !looks_like_sql(&text) {
        return;
    }
    // `const NAME: &str =` or `static NAME: &str =` right before the literal.
    let mut name = String::new();
    if at > 0 && toks[at - 1] == Tok::Punct('=') {
        let from = at.saturating_sub(10);
        for k in (from..at).rev() {
            if let Tok::Ident(kw) = &toks[k]
                && (kw == "const" || kw == "static")
                && let Some(Tok::Ident(n)) = toks.get(k + 1)
            {
                name = format!(" {n}");
                break;
            }
        }
    }
    out.push(Found {
        kind: "lit",
        id: format!("{file}:{line}{name}"),
        text,
    });
}

/// Drops everything from the first `#[cfg(test)] mod name {` on (a unit-test module that
/// closes the file); a `mod tests;` declaration does not cut.
fn cut_tests(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    for (n, l) in lines.iter().enumerate() {
        if l.trim() == "#[cfg(test)]"
            && let Some(next) = lines[n + 1..]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
            && next.starts_with("mod ")
            && next.ends_with('{')
        {
            return lines[..n].join("\n");
        }
    }
    src.to_owned()
}

/// Every `.rs` under `root/sub` except test files, scanned; ids carry the path under
/// `root`.
///
/// # Errors
/// A directory or file cannot be read.
pub fn scan_dir(root: &Path, sub: &str) -> io::Result<Vec<Found>> {
    let mut files = Vec::new();
    walk(&root.join(sub), &mut files)?;
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let in_tests = f.components().any(|c| c.as_os_str() == "tests");
        if name == "tests.rs" || name.ends_with("_tests.rs") || in_tests {
            continue;
        }
        let rel = f
            .strip_prefix(root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        out.extend(scan_rust(&fs::read_to_string(&f)?, &rel));
    }
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            walk(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    Ok(())
}

// ---- sql assets ---------------------------------------------------------------------

/// Every `.sql` file directly under or below `root/sub`, one `file` entry each; ids are the
/// path under `root`.
///
/// # Errors
/// A directory or file cannot be read.
pub fn sql_files(root: &Path, sub: &str) -> io::Result<Vec<Found>> {
    let mut files = Vec::new();
    walk_ext(&root.join(sub), "sql", &mut files)?;
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(Found {
            kind: "file",
            id: rel,
            text: fs::read_to_string(&f)?,
        });
    }
    Ok(out)
}

fn walk_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            walk_ext(&p, ext, out)?;
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
    Ok(())
}

/// Splits a bundle into its `CREATE [OR ALTER] PROCEDURE name` blocks (from one such line
/// to the next, trailing blank lines kept with their block), one `proc` entry each.
pub fn split_procedures(bundle: &str, prefix: &str) -> Vec<Found> {
    let text = bundle.replace("\r\n", "\n");
    let mut starts = Vec::new();
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let u = line.trim_start().to_ascii_uppercase();
        if u.starts_with("CREATE PROCEDURE ")
            || u.starts_with("CREATE OR ALTER PROCEDURE ")
            || u.starts_with("CREATE PROC ")
        {
            starts.push(pos);
        }
        pos += line.len();
    }
    let mut out = Vec::new();
    for (n, s) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(text.len());
        let block = &text[*s..end];
        let head = block.lines().next().unwrap_or("");
        let name = head
            .split_whitespace()
            .skip_while(|w| !w.eq_ignore_ascii_case("PROCEDURE") && !w.eq_ignore_ascii_case("PROC"))
            .nth(1)
            .unwrap_or("?")
            .trim_end_matches('(');
        out.push(Found {
            kind: "proc",
            id: format!("{prefix}{name}"),
            text: block.to_owned(),
        });
    }
    out
}

// ---- pin files ------------------------------------------------------------------------

/// A builder output for one input of its matrix.
pub fn variant(id: &str, text: &str) -> Found {
    Found {
        kind: "variant",
        id: id.to_owned(),
        text: text.to_owned(),
    }
}

/// The pin file of `found`: sorted `kind id sha256 bytes` lines.
pub fn render(found: &[Found]) -> String {
    let mut pins: Vec<Pin> = found.iter().map(Found::pin).collect();
    pins.sort_by(|a, b| (&a.kind, &a.sha256, &a.id).cmp(&(&b.kind, &b.sha256, &b.id)));
    let mut s = String::new();
    for p in pins {
        let _ = writeln!(s, "{}\t{}\t{}\t{}", p.kind, p.id, p.sha256, p.bytes);
    }
    s
}

/// Parses a pin file.
pub fn parse(file: &str) -> Vec<Pin> {
    file.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() == 4).then(|| Pin {
                kind: c[0].to_owned(),
                id: c[1].to_owned(),
                sha256: c[2].to_owned(),
                bytes: c[3].parse().unwrap_or(0),
            })
        })
        .collect()
}

/// How the found texts differ from a pin file; empty when they match.
pub fn diff(pinned: &[Pin], found: &[Found]) -> Vec<String> {
    let mut want: BTreeMap<(String, String), Vec<&Pin>> = BTreeMap::new();
    for p in pinned {
        want.entry((p.kind.clone(), p.sha256.clone()))
            .or_default()
            .push(p);
    }
    let mut extra = Vec::new();
    for f in found {
        let p = f.pin();
        match want.get_mut(&(p.kind.clone(), p.sha256.clone())) {
            Some(v) if !v.is_empty() => {
                v.pop();
            }
            _ => extra.push(format!(
                "changed or new {} {} ({})",
                p.kind,
                p.id,
                &p.sha256[..12]
            )),
        }
    }
    let mut out = extra;
    for ((kind, sha), v) in want {
        for p in v {
            out.push(format!(
                "missing or changed {kind} {} ({})",
                p.id,
                &sha[..12]
            ));
        }
    }
    out
}

/// Compares `found` with the pin file at `path`; with `DL_WRITE_PINS=1` writes the file
/// instead. Panics with the differences, which is what a pin test wants.
pub fn check_or_write(path: &Path, found: &[Found]) {
    if std::env::var("DL_WRITE_PINS").is_ok_and(|v| v == "1") {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).expect("create the pin directory");
        }
        fs::write(path, render(found)).expect("write the pin file");
        return;
    }
    let pinned = fs::read_to_string(path).unwrap_or_else(|e| {
        panic!(
            "pin file {} is missing ({e}); run with DL_WRITE_PINS=1",
            path.display()
        )
    });
    let d = diff(&parse(&pinned), found);
    assert!(
        d.is_empty(),
        "SQL text differs from {} ({} differences):\n{}",
        path.display(),
        d.len(),
        d.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[cfg(test)]
mod tests;
