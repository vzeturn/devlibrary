//! Request parsing: a sans-I/O HTTP/1.1 head parser (RFC 9112) with hard limits.

use std::net::SocketAddr;
use std::str::FromStr;

use dl_http::{Headers, Method};

use crate::Error;
use crate::error::refuse;

/// A parsed request as handed to a [`Handler`](crate::Handler).
#[derive(Debug, Clone)]
pub struct Request {
    /// The method (`TRACE` and unknown methods never get this far: 501).
    pub method: Method,
    /// The request target exactly as received, always origin-form (`/path?query`).
    pub target: String,
    /// The part of the target before `?`, not percent-decoded.
    pub path: String,
    /// The part after `?`, if any, not percent-decoded.
    pub query: Option<String>,
    /// The header fields; values are ASCII without control characters.
    pub headers: Headers,
    /// The body (at most `max_body` bytes), empty when there is none.
    pub body: Vec<u8>,
    /// The peer's address (the TCP peer, never a forwarded one).
    pub peer: SocketAddr,
}

impl Request {
    /// The first value of header `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }

    /// The token of an `Authorization: Bearer <token>` header, if well formed.
    pub fn bearer_token(&self) -> Option<&str> {
        bearer(&self.headers)
    }
}

pub(crate) fn bearer(headers: &Headers) -> Option<&str> {
    let value = headers.get("authorization")?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Size limits applied while parsing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub max_request_line: usize,
    pub max_head: usize,
    pub max_headers: usize,
    pub max_body: usize,
}

/// The parsed request line and header fields.
#[derive(Debug)]
pub(crate) struct Head {
    pub method: Method,
    pub target: String,
    pub headers: Headers,
    pub content_length: usize,
    pub expect_continue: bool,
    pub keep_alive: bool,
    /// The HTTP minor version (0 or 1).
    pub minor: u8,
}

fn find_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Parses the head at the start of `buf`.
///
/// Returns `Ok(None)` while the head is incomplete (and still within the limits),
/// `Ok(Some((head, consumed)))` when it is complete, and `Err(Error::Request)` with the
/// status to answer for anything wrong. Never panics, whatever the bytes.
pub(crate) fn parse_head(buf: &[u8], limits: &Limits) -> Result<Option<(Head, usize)>, Error> {
    // Bytes that can never appear in a valid head are refused at once; whatever follows the
    // blank line (a body, a pipelined request, WebSocket frames) is not part of the head.
    let end = find_end(buf);
    check_bytes(&buf[..end.map_or(buf.len(), |e| e + 4)])?;
    let Some(end) = end else {
        let first_line = buf.iter().position(|&b| b == b'\n').unwrap_or(buf.len());
        if first_line > limits.max_request_line {
            return Err(refuse(414, "request_line_too_long"));
        }
        if buf.len() > limits.max_head {
            return Err(refuse(431, "head_too_large"));
        }
        return Ok(None);
    };
    let consumed = end + 4;
    if consumed > limits.max_head {
        return Err(refuse(431, "head_too_large"));
    }
    // `buf[..end]` holds the lines separated by CRLF, without the final CRLF CRLF.
    let text = &buf[..end];
    let mut lines = text
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let request_line = lines.next().unwrap_or(&[]);
    if request_line.len() > limits.max_request_line {
        return Err(refuse(414, "request_line_too_long"));
    }
    let (method, target, minor) = parse_request_line(request_line)?;

    let mut headers = Headers::new();
    let mut count = 0usize;
    for line in lines {
        count += 1;
        if count > limits.max_headers {
            return Err(refuse(431, "too_many_headers"));
        }
        let (name, value) = split_field(line)?;
        headers
            .append(name, value)
            .map_err(|_| refuse(400, "bad_header"))?;
    }

    let head = finish_head(method, target, minor, headers, limits)?;
    Ok(Some((head, consumed)))
}

/// Rejects NUL and other control bytes, bytes above 0x7e, a lone CR and a lone LF.
fn check_bytes(buf: &[u8]) -> Result<(), Error> {
    let bad = || refuse(400, "bad_byte");
    for (i, &b) in buf.iter().enumerate() {
        match b {
            b'\r' => {
                // A CR is only valid before LF; at the very end of the buffer the LF may
                // simply not have arrived yet.
                if i + 1 < buf.len() && buf[i + 1] != b'\n' {
                    return Err(bad());
                }
            }
            b'\n' => {
                if i == 0 || buf[i - 1] != b'\r' {
                    return Err(bad());
                }
            }
            b'\t' | 0x20..=0x7e => {}
            _ => return Err(bad()),
        }
    }
    Ok(())
}

fn parse_request_line(line: &[u8]) -> Result<(Method, String, u8), Error> {
    // Exactly two single spaces (RFC 9112 section 3: SP separators, no extra whitespace).
    let mut parts = line.split(|&b| b == b' ');
    let (Some(m), Some(t), Some(v), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(refuse(400, "bad_request_line"));
    };
    if m.is_empty() || !m.iter().all(|&b| is_tchar(b)) {
        return Err(refuse(400, "bad_method"));
    }
    // ASCII was checked, so the conversions cannot fail; the fallbacks keep it panic-free.
    let method = std::str::from_utf8(m)
        .ok()
        .and_then(|s| Method::from_str(s).ok())
        .filter(|m| *m != Method::Trace)
        .ok_or_else(|| refuse(501, "method_not_implemented"))?;
    if t.is_empty() || t[0] != b'/' || t.contains(&b'#') || t.contains(&b'\t') {
        return Err(refuse(400, "bad_target"));
    }
    let target = String::from_utf8_lossy(t).into_owned();
    let minor = match v {
        b"HTTP/1.1" => 1,
        b"HTTP/1.0" => 0,
        _ if v.starts_with(b"HTTP/")
            && v.len() == 8
            && v[5].is_ascii_digit()
            && v[6] == b'.'
            && v[7].is_ascii_digit() =>
        {
            return Err(refuse(505, "http_version_not_supported"));
        }
        _ => return Err(refuse(400, "bad_version")),
    };
    Ok((method, target, minor))
}

/// Splits `name: value`; obsolete line folding and whitespace before the colon are refused
/// (RFC 9112 sections 5.1 and 5.2).
fn split_field(line: &[u8]) -> Result<(&str, &str), Error> {
    let bad = || refuse(400, "bad_header");
    if matches!(line.first(), None | Some(b' ' | b'\t')) {
        return Err(bad());
    }
    let colon = line.iter().position(|&b| b == b':').ok_or_else(bad)?;
    let (name, value) = (&line[..colon], &line[colon + 1..]);
    if name.is_empty() || !name.iter().all(|&b| is_tchar(b)) {
        return Err(bad());
    }
    let name = std::str::from_utf8(name).map_err(|_| bad())?;
    let value = std::str::from_utf8(value).map_err(|_| bad())?;
    Ok((name, value.trim_matches([' ', '\t'])))
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Framing and connection semantics: Host, Content-Length, Transfer-Encoding, Expect,
/// Connection.
fn finish_head(
    method: Method,
    target: String,
    minor: u8,
    headers: Headers,
    limits: &Limits,
) -> Result<Head, Error> {
    {
        let mut hosts = headers.get_all("host");
        match (hosts.next(), hosts.next()) {
            (Some(h), None) if !h.is_empty() => {}
            _ => return Err(refuse(400, "bad_host_header")),
        }
    }
    let lengths: Vec<&str> = headers.get_all("content-length").collect();
    if headers.contains("transfer-encoding") {
        // A request with both is a smuggling vector (RFC 9112 section 6.1): refuse it.
        return Err(if lengths.is_empty() {
            refuse(501, "transfer_encoding_not_supported")
        } else {
            refuse(400, "content_length_with_transfer_encoding")
        });
    }
    let content_length = match lengths.as_slice() {
        [] => 0,
        [one] => parse_length(one)?,
        _ => return Err(refuse(400, "duplicate_content_length")),
    };
    if content_length > limits.max_body {
        return Err(refuse(413, "body_too_large"));
    }
    let expect_continue = match headers.get("expect") {
        None => false,
        Some(v) if v.eq_ignore_ascii_case("100-continue") => true,
        Some(_) => return Err(refuse(417, "expectation_failed")),
    };
    let keep_alive = if headers.has_token("connection", "close") {
        false
    } else if minor == 0 {
        headers.has_token("connection", "keep-alive")
    } else {
        true
    };
    Ok(Head {
        method,
        target,
        headers,
        content_length,
        expect_continue,
        keep_alive,
        minor,
    })
}

/// 1 to 18 ASCII digits (more than any limit we accept, and no overflow).
fn parse_length(v: &str) -> Result<usize, Error> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(400, "bad_content_length"));
    }
    if v.len() > 18 {
        return Err(refuse(413, "body_too_large"));
    }
    v.parse::<usize>()
        .map_err(|_| refuse(400, "bad_content_length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        max_request_line: 256,
        max_head: 1024,
        max_headers: 8,
        max_body: 100,
    };

    fn status(buf: &[u8]) -> Option<u16> {
        match parse_head(buf, &LIMITS) {
            Err(Error::Request { status, .. }) => Some(status),
            Err(e) => panic!("unexpected error {e}"),
            Ok(_) => None,
        }
    }

    #[test]
    fn parses_a_simple_request() {
        let raw = b"GET /edge/v1/health?x=1 HTTP/1.1\r\nHost: a.example\r\nX-Y:  z \r\n\r\nrest";
        let (head, used) = parse_head(raw, &LIMITS).unwrap().unwrap();
        assert_eq!(head.method, Method::Get);
        assert_eq!(head.target, "/edge/v1/health?x=1");
        assert_eq!(head.headers.get("x-y"), Some("z"));
        assert!(head.keep_alive);
        assert_eq!(&raw[used..], b"rest");
    }

    #[test]
    fn bytes_after_the_head_are_not_inspected() {
        // A binary body, or the first WebSocket frame, right behind the blank line.
        let mut raw = b"POST /a HTTP/1.1\r\nHost: a\r\nContent-Length: 4\r\n\r\n".to_vec();
        let head_len = raw.len();
        raw.extend_from_slice(&[0x00, 0xff, 0x81, 0x85, b'\n', b'\r']);
        let (head, used) = parse_head(&raw, &LIMITS).unwrap().unwrap();
        assert_eq!((used, head.content_length), (head_len, 4));
    }

    #[test]
    fn incomplete_heads_wait() {
        let raw = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        for n in 0..raw.len() {
            assert!(
                parse_head(&raw[..n], &LIMITS).unwrap().is_none(),
                "prefix {n}"
            );
        }
        assert!(parse_head(raw, &LIMITS).unwrap().is_some());
    }

    /// Statuses follow RFC 9110/9112/6585: 400 syntax, 414 long target, 431 large fields,
    /// 413 content too large, 417 expectation, 501 not implemented, 505 version.
    #[test]
    fn refusals() {
        let cases: &[(&[u8], u16)] = &[
            (b"\r\n\r\n", 400),
            (b"GET\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\n\r\n", 400), // no Host
            (b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost:\r\n\r\n", 400),
            (b"GET  / HTTP/1.1\r\nHost: a\r\n\r\n", 400), // two spaces
            (b"GET / HTTP/1.1 \r\nHost: a\r\n\r\n", 400),
            (b"get / HTTP/1.1\r\nHost: a\r\n\r\n", 501),
            (b"BREW / HTTP/1.1\r\nHost: a\r\n\r\n", 501),
            (b"TRACE / HTTP/1.1\r\nHost: a\r\n\r\n", 501),
            (b"G@T / HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET http://x/ HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET * HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET /a#b HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET /\x00 HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET /\xc3\xa9 HTTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET / HTTP/2.0\r\nHost: a\r\n\r\n", 505),
            (b"GET / HTTP/1.2\r\nHost: a\r\n\r\n", 505),
            (b"GET / FTP/1.1\r\nHost: a\r\n\r\n", 400),
            (b"GET / HTTP/1.1\nHost: a\n\n", 400), // bare LF
            (b"GET / HTTP/1.1\r\nHost: a\rX: b\r\n\r\n", 400), // bare CR
            (b"GET / HTTP/1.1\r\nHost: a\r\n folded\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost : a\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost: a\r\nno colon\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost: a\r\n: v\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost: a\r\nX: \x01\r\n\r\n", 400),
            (b"GET / HTTP/1.1\r\nHost: a\r\nX: caf\xc3\xa9\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: -1\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 1x\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length:\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 101\r\n\r\n", 413),
            (b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999999999999999999\r\n\r\n", 413),
            (b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n", 501),
            (b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n", 400),
            (b"POST / HTTP/1.1\r\nHost: a\r\nExpect: magic\r\n\r\n", 417),
        ];
        for (raw, want) in cases {
            assert_eq!(
                status(raw),
                Some(*want),
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn size_limits() {
        let long_line = format!("GET /{} HTTP/1.1\r\nHost: a\r\n\r\n", "a".repeat(300));
        assert_eq!(status(long_line.as_bytes()), Some(414));
        // Still unterminated, but the request line alone is already too long.
        assert_eq!(
            status(format!("GET /{}", "a".repeat(300)).as_bytes()),
            Some(414)
        );
        let big = format!(
            "GET / HTTP/1.1\r\nHost: a\r\nX: {}\r\n\r\n",
            "a".repeat(2000)
        );
        assert_eq!(status(big.as_bytes()), Some(431));
        // Never terminated: refused once the buffer passes the cap.
        let open = format!("GET / HTTP/1.1\r\nHost: a\r\nX: {}", "a".repeat(2000));
        assert_eq!(status(open.as_bytes()), Some(431));
        let many: String = (0..9).map(|i| format!("X{i}: v\r\n")).collect();
        let many = format!("GET / HTTP/1.1\r\nHost: a\r\n{many}\r\n");
        assert_eq!(status(many.as_bytes()), Some(431));
        // Exactly at the body limit passes.
        let ok = b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 100\r\n\r\n";
        assert!(parse_head(ok, &LIMITS).unwrap().is_some());
    }

    #[test]
    fn connection_semantics() {
        let ka = |raw: &[u8]| parse_head(raw, &LIMITS).unwrap().unwrap().0.keep_alive;
        assert!(ka(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n"));
        assert!(!ka(
            b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n"
        ));
        assert!(!ka(b"GET / HTTP/1.0\r\nHost: a\r\n\r\n"));
        assert!(ka(
            b"GET / HTTP/1.0\r\nHost: a\r\nConnection: Keep-Alive\r\n\r\n"
        ));
        let h = parse_head(
            b"POST / HTTP/1.1\r\nHost: a\r\nExpect: 100-Continue\r\nContent-Length: 3\r\n\r\n",
            &LIMITS,
        )
        .unwrap()
        .unwrap()
        .0;
        assert!(h.expect_continue);
        assert_eq!(h.content_length, 3);
    }

    #[test]
    fn bearer_parsing() {
        let mut h = Headers::new();
        h.append("Authorization", "Bearer  abc.def ").unwrap();
        assert_eq!(bearer(&h), Some("abc.def"));
        let mut h = Headers::new();
        h.append("Authorization", "bearer t").unwrap();
        assert_eq!(bearer(&h), Some("t"));
        for bad in ["Basic dTpw", "Bearer", "Bearer ", "t"] {
            let mut h = Headers::new();
            h.append("Authorization", bad).unwrap();
            assert_eq!(bearer(&h), None, "{bad}");
        }
    }

    /// A deterministic xorshift stream (no external RNG): random and mutated heads never panic.
    #[test]
    fn random_bytes_never_panic() {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let seed = b"POST /a?b=c HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nX-A: b\r\n\r\n";
        for round in 0..20_000 {
            let len = (next() % 200) as usize;
            let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if round % 2 == 0 {
                buf = seed.to_vec();
                for _ in 0..(next() % 4) {
                    let i = (next() as usize) % buf.len();
                    buf[i] = next() as u8;
                }
                buf.truncate((next() as usize) % (buf.len() + 1));
            }
            let _ = parse_head(&buf, &LIMITS);
        }
    }
}
