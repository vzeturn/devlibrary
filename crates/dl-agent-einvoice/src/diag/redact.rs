//! Credential removal and clipping for every host string the diagnostic reports.
//!
//! Over-redacts rather than under-redacts: secrets win over the readability of the line, but
//! only the credential token is replaced (the Go agent's `diagRedact`, without a regex engine).

const MASK: &str = "***";

/// Trims `s` to at most `max` bytes on a character boundary, marking the cut with "…".
pub fn clip(s: &str, max: usize) -> String {
    let s = s.replace('\0', "");
    let s = s.trim();
    if s.len() <= max {
        return s.to_owned();
    }
    let mut cut = max.saturating_sub("…".len());
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}

/// The treatment of every host string that may carry a credential: redact, then clip.
pub fn clean(s: &str, max: usize) -> String {
    clip(&redact(s), max)
}

/// `s` without credentials in URLs, authorization headers, `-u user:pass`, `name=value`
/// pairs and password flags (`-p x`, `/p:x`, `--password=x`).
pub fn redact(s: &str) -> String {
    let s = rewrite(s, user_info);
    let s = rewrite(&s, auth_scheme);
    let s = rewrite(&s, user_flag);
    let s = rewrite(&s, pair);
    rewrite(&s, password_flag)
}

/// Walks `s`; where `f(s, i)` answers `Some((end, replacement))`, `s[i..end]` is replaced.
fn rewrite(s: &str, f: impl Fn(&str, usize) -> Option<(usize, String)>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if let Some((end, rep)) = f(s, i)
            && end > i
        {
            out.push_str(&rep);
            i = end;
            continue;
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Token start: the beginning, or after whitespace.
fn token_start(s: &str, i: usize) -> bool {
    i == 0 || s.as_bytes()[i - 1].is_ascii_whitespace()
}

/// Word start: the beginning, or after a non-word byte.
fn word_start(s: &str, i: usize) -> bool {
    i == 0 || !is_word(s.as_bytes()[i - 1])
}

/// Length in bytes of the run of bytes at the start of `s` that satisfy `f`.
fn run(s: &str, f: impl Fn(u8) -> bool) -> usize {
    s.bytes().take_while(|b| f(*b)).count()
}

/// `scheme://user:pass@host` → `scheme://***:***@host`.
fn user_info(s: &str, i: usize) -> Option<(usize, String)> {
    let b = s.as_bytes();
    if !b[i].is_ascii_alphabetic() || !word_start(s, i) {
        return None;
    }
    let rest = &s[i..];
    let scheme = run(rest, |c| c.is_ascii_alphanumeric() || b"+.-".contains(&c));
    let rest2 = rest[scheme..].strip_prefix("://")?;
    let user = run(rest2, |c| {
        !(c == b'/' || c == b':' || c == b'@' || c.is_ascii_whitespace())
    });
    let after_user = rest2[user..].strip_prefix(':')?;
    let pass = run(after_user, |c| {
        !(c == b'/' || c == b'@' || c.is_ascii_whitespace())
    });
    let tail = after_user[pass..].strip_prefix('@')?;
    if user == 0 || pass == 0 {
        return None;
    }
    let end = s.len() - tail.len();
    Some((end, format!("{}://{MASK}:{MASK}@", &rest[..scheme])))
}

/// `Bearer x`, `Basic x`, `Digest x`, `Negotiate x`, `NTLM x` → the credential is replaced.
fn auth_scheme(s: &str, i: usize) -> Option<(usize, String)> {
    const SCHEMES: [&str; 5] = ["bearer", "basic", "digest", "negotiate", "ntlm"];
    if !word_start(s, i) {
        return None;
    }
    let rest = &s[i..];
    let name = SCHEMES.iter().find(|n| {
        rest.get(..n.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(n))
    })?;
    let after = &rest[name.len()..];
    let gap = run(after, |c| c.is_ascii_whitespace());
    if gap == 0 {
        return None;
    }
    let cred = run(&after[gap..], |c| {
        c.is_ascii_alphanumeric() || b"._~+/=-".contains(&c)
    });
    if cred == 0 {
        return None;
    }
    let end = i + name.len() + gap + cred;
    Some((
        end,
        format!("{}{}{MASK}", &rest[..name.len()], &after[..gap]),
    ))
}

/// A quoted value (`"…"`) or a run of non-space bytes at the start of `s`; its length.
fn quoted_or_word(s: &str) -> usize {
    if let Some(r) = s.strip_prefix('"')
        && let Some(q) = r.find('"')
    {
        return q + 2;
    }
    run(s, |c| !c.is_ascii_whitespace())
}

/// `-u user:pass`, `--user=user:pass` → `-u user:***`.
fn user_flag(s: &str, i: usize) -> Option<(usize, String)> {
    if !token_start(s, i) {
        return None;
    }
    let rest = &s[i..];
    let flag = ["--user", "-u"].into_iter().find(|f| {
        rest.get(..f.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(f))
    })?;
    let mut at = flag.len();
    let after = &rest[at..];
    at += if after.starts_with('=') {
        1
    } else {
        run(after, |c| c.is_ascii_whitespace())
    };
    at += usize::from(rest[at..].starts_with('"'));
    let user = run(&rest[at..], |c| {
        !(c.is_ascii_whitespace() || c == b':' || c == b'"')
    });
    if user == 0 {
        return None;
    }
    at += user;
    let val = rest[at..].strip_prefix(':')?;
    at += 1;
    let secret = quoted_or_word(val);
    if secret == 0 {
        return None;
    }
    Some((i + at + secret, format!("{}{MASK}", &rest[..at])))
}

/// Names that may hold a credential, inside a `name=value` pair.
const SECRET_NAMES: [&str; 9] = [
    "password", "passwd", "pwd", "pass", "secret", "token", "apikey", "api_key", "key",
];

fn secret_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    SECRET_NAMES.iter().any(|k| low.contains(k))
        || low.contains("mat_khau")
        || low.contains("matkhau")
}

/// `name=value` / `name: value` where the name is credential-like → the value is replaced.
fn pair(s: &str, i: usize) -> Option<(usize, String)> {
    let b = s.as_bytes();
    if !(b[i].is_ascii_alphabetic() || b[i] == b'_') || !word_start(s, i) {
        return None;
    }
    let rest = &s[i..];
    let name = run(rest, |c| c.is_ascii_alphabetic() || c == b'_');
    if !secret_name(&rest[..name]) {
        return None;
    }
    let mut at = name + run(&rest[name..], |c| c == b' ' || c == b'\t');
    if !matches!(rest.as_bytes().get(at), Some(b'=' | b':')) {
        return None;
    }
    at += 1;
    at += run(&rest[at..], |c| c == b' ' || c == b'\t');
    let value = &rest[at..];
    let len = if let Some(r) = value.strip_prefix('"') {
        r.find('"').map(|q| q + 2)
    } else if let Some(r) = value.strip_prefix('\'') {
        r.find('\'').map(|q| q + 2)
    } else {
        None
    }
    .or_else(|| {
        value
            .strip_prefix('{')
            .and_then(|r| r.find('}'))
            .map(|q| q + 2)
    })
    .unwrap_or_else(|| run(value, |c| !b";&\r\n\"'".contains(&c)));
    if len == 0 {
        return None;
    }
    Some((i + at + len, format!("{}{MASK}", &rest[..at])))
}

/// Password flags, longest first: `--password`, `--pass`, `-pwd`, `-pw`, `-p`, `/password`, …
const PASSWORD_FLAGS: [&str; 10] = [
    "--password",
    "--pass",
    "-pwd",
    "-pw",
    "-p",
    "/password",
    "/pass",
    "/pwd",
    "/pw",
    "/p",
];

/// `-p x`, `/p:x`, `-PSecret`, `--password=x` → the value is replaced.
fn password_flag(s: &str, i: usize) -> Option<(usize, String)> {
    if !token_start(s, i) {
        return None;
    }
    let rest = &s[i..];
    for flag in PASSWORD_FLAGS {
        if !rest
            .get(..flag.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(flag))
        {
            continue;
        }
        let after = &rest[flag.len()..];
        // The separator is greedy, then gives back what the value needs.
        let sep = if after.starts_with([':', '=']) {
            1
        } else {
            run(after, |c| c.is_ascii_whitespace())
        };
        for sep in [sep, 0] {
            let value = quoted_or_word(&after[sep..]);
            if value > 0 {
                let at = flag.len() + sep;
                return Some((i + at + value, format!("{}{MASK}", &rest[..at])));
            }
        }
    }
    None
}
