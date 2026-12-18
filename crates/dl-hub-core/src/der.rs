//! The few DER reads the hub needs (RT-3590 slice 7), ported from `domain/der.ts` and `domain/edgeCsr.ts`:
//! a PKCS#10 request (RFC 2986) is checked structurally and a certificate's key and expiry are read.
//! The signature check itself stays in WebCrypto; answers are `ok` or `err` then newline-separated fields.

use crate::js::{is_js_ws, js_to_number};

/// One DER element: tag, value bytes, and tag+length+value bytes.
#[derive(Clone, Copy)]
struct Node<'a> {
    tag: u8,
    body: &'a [u8],
    raw: &'a [u8],
}

/// A DER read error (`DerError`, shown as `malformed: ..` for a request) or a plain refusal.
enum Fail {
    Der(String),
    Refused(String),
}

type Res<T> = Result<T, Fail>;

fn der<T>(msg: impl Into<String>) -> Res<T> {
    Err(Fail::Der(msg.into()))
}

fn refuse<T>(msg: impl Into<String>) -> Res<T> {
    Err(Fail::Refused(msg.into()))
}

const SEQUENCE: u8 = 0x30;

const OID_EC_PUBLIC_KEY: &str = "2a8648ce3d0201";
const OID_P256: &str = "2a8648ce3d030107";
const OID_ECDSA_SHA256: &str = "2a8648ce3d040302";
const OID_COMMON_NAME: &str = "550403";
const OID_EXTENSION_REQUEST: &str = "2a864886f70d01090e";
const OID_SAN: &str = "551d11";

fn elements(bytes: &[u8]) -> Res<Vec<Node<'_>>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let tag = bytes[i];
        let Some(&first) = bytes.get(i + 1) else {
            return der("truncated");
        };
        let mut len = usize::from(first);
        let mut head = 2;
        if first & 0x80 != 0 {
            let count = usize::from(first & 0x7f);
            if !(1..=3).contains(&count) || i + 2 + count > bytes.len() {
                return der("bad length");
            }
            len = bytes[i + 2..i + 2 + count].iter().fold(0, |n, b| n * 256 + usize::from(*b));
            head += count;
        }
        let end = i + head + len;
        if end > bytes.len() {
            return der("truncated");
        }
        out.push(Node { tag, body: &bytes[i + head..end], raw: &bytes[i..end] });
        i = end;
    }
    Ok(out)
}

fn at<'a>(nodes: &[Node<'a>], index: usize, tag: u8) -> Res<Node<'a>> {
    match nodes.get(index) {
        Some(n) if n.tag == tag => Ok(*n),
        _ => der(format!("expected tag {tag} at {index}")),
    }
}

fn sequence(bytes: &[u8]) -> Res<Vec<Node<'_>>> {
    let top = elements(bytes)?;
    if top.len() != 1 {
        return der("trailing data");
    }
    elements(at(&top, 0, SEQUENCE)?.body)
}

/// `atob` (forgiving base64) of text that holds no whitespace.
fn from_base64(text: &str) -> Res<Vec<u8>> {
    let mut s = text.as_bytes();
    if s.len().is_multiple_of(4) {
        if let Some(rest) = s.strip_suffix(b"==") {
            s = rest;
        } else if let Some(rest) = s.strip_suffix(b"=") {
            s = rest;
        }
    }
    if s.len() % 4 == 1 {
        return der("bad base64");
    }
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0u32);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return der("bad base64"),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

fn to_base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                out.push(char::from(T[(n >> (18 - 6 * k) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn pem_class(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') || is_js_ws(c)
}

/// `pemToDer`: the first `-----BEGIN label----- body -----END label-----` whose body is base64 and whitespace.
fn pem_to_der(pem: &str, label: &str) -> Res<Vec<u8>> {
    let (begin, end) = (format!("-----BEGIN {label}-----"), format!("-----END {label}-----"));
    let mut from = 0;
    while let Some(p) = pem[from..].find(&begin) {
        let start = from + p + begin.len();
        let run = pem[start..].find(|c| !pem_class(c)).unwrap_or(pem.len() - start);
        if run > 0 && pem[start + run..].starts_with(&end) {
            let text: String = pem[start..start + run].chars().filter(|c| !is_js_ws(*c)).collect();
            return from_base64(&text);
        }
        from += p + 1;
    }
    der(format!("no PEM block {label}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `new TextDecoder().decode`: lossy UTF-8 without a leading byte order mark.
fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(b)).into_owned()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// UTCTime (YYMMDDHHMMSSZ) or GeneralizedTime (YYYYMMDDHHMMSSZ) as unix seconds, like `Date.UTC`.
fn time(n: Node<'_>) -> Res<i64> {
    let body = text(n.body);
    let full = if n.tag == 0x17 {
        let head: Vec<u16> = body.encode_utf16().take(2).collect();
        let year = js_to_number(&String::from_utf16_lossy(&head));
        format!("{}{body}", if year < 50.0 { "20" } else { "19" })
    } else {
        body
    };
    let b = full.as_bytes();
    if b.len() != 15 || b[14] != b'Z' || !b[..14].iter().all(u8::is_ascii_digit) || (n.tag != 0x17 && n.tag != 0x18) {
        return der("bad time");
    }
    let f = |from: usize, to: usize| full[from..to].parse::<i64>().unwrap_or(0);
    let year = f(0, 4);
    let year = if year < 100 { 1900 + year } else { year };
    let months = year * 12 + f(4, 6) - 1;
    let days = days_from_civil(months.div_euclid(12), months.rem_euclid(12) + 1, 1) + f(6, 8) - 1;
    Ok(days * 86400 + f(8, 10) * 3600 + f(10, 12) * 60 + f(12, 14))
}

fn leaf(pem: &str) -> Res<String> {
    let der_bytes = pem_to_der(pem, "CERTIFICATE")?;
    let tbs = elements(at(&sequence(&der_bytes)?, 0, SEQUENCE)?.body)?;
    let base = if tbs.first().is_some_and(|n| n.tag == 0xa0) { 1 } else { 0 };
    let validity = elements(at(&tbs, base + 3, SEQUENCE)?.body)?;
    let spki = at(&tbs, base + 5, SEQUENCE)?;
    let Some(not_after) = validity.get(1) else {
        return der("no notAfter");
    };
    Ok(format!("{}\n{}", to_base64(spki.raw), time(*not_after)?))
}

fn finish(r: Res<String>, prefix: &str) -> String {
    match r {
        Ok(body) => format!("ok\n{body}"),
        Err(Fail::Der(m)) => format!("err\n{prefix}{m}"),
        Err(Fail::Refused(m)) => format!("err\n{m}"),
    }
}

/// `leafCert`: `ok\\n<spki base64>\\n<notAfter unix seconds>` or `err\\n<DerError message>`.
pub fn leaf_cert(pem: &str) -> String {
    finish(leaf(pem), "")
}

fn check_subject(subject: Node<'_>, name: &str) -> Res<()> {
    for rdn in elements(subject.body)? {
        for attr in elements(rdn.body)? {
            let parts = elements(attr.body)?;
            match (parts.first(), parts.get(1)) {
                (Some(oid), Some(value)) if hex(oid.body) == OID_COMMON_NAME && text(value.body) == name => {}
                _ => return refuse("subject names something else"),
            }
        }
    }
    Ok(())
}

fn check_key(spki: Node<'_>) -> Res<()> {
    let algorithm = elements(at(&elements(spki.body)?, 0, SEQUENCE)?.body)?;
    let oids: Vec<String> = algorithm.iter().map(|n| hex(n.body)).collect();
    if oids.len() != 2 || oids[0] != OID_EC_PUBLIC_KEY || oids[1] != OID_P256 {
        return refuse("key is not ECDSA P-256");
    }
    Ok(())
}

fn check_names(attributes: Node<'_>, name: &str) -> Res<()> {
    let list = elements(attributes.body)?;
    if list.len() != 1 {
        return refuse("expected one attribute");
    }
    let parts = elements(at(&list, 0, SEQUENCE)?.body)?;
    let (Some(oid), Some(values)) = (parts.first(), parts.get(1)) else {
        return refuse("unexpected attribute");
    };
    if hex(oid.body) != OID_EXTENSION_REQUEST {
        return refuse("unexpected attribute");
    }
    let extensions = sequence(values.body)?;
    if extensions.len() != 1 {
        return refuse("only subjectAltName is allowed");
    }
    let extension = elements(at(&extensions, 0, SEQUENCE)?.body)?;
    let value = extension.last();
    let san = hex(at(&extension, 0, 0x06)?.body) == OID_SAN;
    let value = match value {
        Some(v) if san && v.tag == 0x04 => v,
        _ => return refuse("only subjectAltName is allowed"),
    };
    let names = sequence(value.body)?;
    // GeneralName dNSName is [2] IMPLICIT IA5String.
    match names.first() {
        Some(only) if names.len() == 1 && only.tag == 0x82 && text(only.body) == name => Ok(()),
        _ => refuse(format!("must name only {name}")),
    }
}

/// An INTEGER's value as 32 big-endian bytes.
fn fixed32(integer: &[u8]) -> Res<[u8; 32]> {
    let start = integer.iter().take(integer.len().saturating_sub(1)).take_while(|b| **b == 0).count();
    let v = &integer[start..];
    if v.len() > 32 {
        return refuse("bad signature");
    }
    let mut out = [0u8; 32];
    out[32 - v.len()..].copy_from_slice(v);
    Ok(out)
}

fn csr_parts(pem: &str, name: &str) -> Res<String> {
    let der_bytes = pem_to_der(pem, "CERTIFICATE REQUEST")?;
    let top = sequence(&der_bytes)?;
    let (Some(info), Some(algorithm), Some(signature)) = (top.first(), top.get(1), top.get(2)) else {
        return refuse("not a request");
    };
    if info.tag != SEQUENCE || signature.tag != 0x03 {
        return refuse("not a request");
    }
    let fields = elements(info.body)?;
    check_subject(at(&fields, 1, SEQUENCE)?, name)?;
    let spki = at(&fields, 2, SEQUENCE)?;
    check_key(spki)?;
    check_names(at(&fields, 3, 0xa0)?, name)?;
    if fields.len() != 4 {
        return refuse("unexpected fields");
    }
    let oid = elements(algorithm.body)?;
    if oid.first().is_none_or(|o| hex(o.body) != OID_ECDSA_SHA256) {
        return refuse("signature is not ECDSA with SHA-256");
    }
    // BIT STRING: one "unused bits" byte, then SEQUENCE { r INTEGER, s INTEGER }.
    let rs = sequence(signature.body.get(1..).unwrap_or(&[]))?;
    let (Some(r), Some(s)) = (rs.first(), rs.get(1)) else {
        return refuse("bad signature");
    };
    let mut raw = [0u8; 64];
    raw[..32].copy_from_slice(&fixed32(r.body)?);
    raw[32..].copy_from_slice(&fixed32(s.body)?);
    Ok(format!("{}\n{}\n{}\n{}", to_base64(&der_bytes), to_base64(info.raw), to_base64(spki.raw), to_base64(&raw)))
}

/// `checkCsr` without the WebCrypto verify: `ok` then base64 of the request, its signed part, its SPKI and the
/// raw 64-byte signature, or `err` then the refusal message.
pub fn csr(pem: &str, name: &str) -> String {
    finish(csr_parts(pem, name), "malformed: ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_forgives() {
        for n in 0..10u8 {
            let bytes: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(from_base64(&to_base64(&bytes)).ok(), Some(bytes.clone()));
        }
        assert_eq!(from_base64("QQ").ok(), Some(b"A".to_vec()));
        assert!(from_base64("Q").is_err());
        assert!(from_base64("Q=Q=").is_err());
    }

    #[test]
    fn elements_report_the_old_messages() {
        assert!(matches!(elements(&[0x30]), Err(Fail::Der(m)) if m == "truncated"));
        assert!(matches!(elements(&[0x30, 0x80]), Err(Fail::Der(m)) if m == "bad length"));
        assert!(matches!(elements(&[0x30, 0x05, 1]), Err(Fail::Der(m)) if m == "truncated"));
        assert_eq!(elements(&[0x04, 0x01, 7, 0x05, 0x00]).map(|v| v.len()).ok(), Some(2));
    }

    #[test]
    fn time_follows_date_utc() {
        let n = |tag, s: &'static str| Node { tag, body: s.as_bytes(), raw: s.as_bytes() };
        assert_eq!(time(n(0x17, "250102030405Z")).ok(), Some(1_735_787_045));
        assert_eq!(time(n(0x18, "19700101000000Z")).ok(), Some(0));
        assert_eq!(time(n(0x18, "20240100000000Z")).ok(), Some(1_703_980_800));
        assert!(time(n(0x16, "250102030405Z")).is_err());
        assert!(time(n(0x17, "2501020304Z")).is_err());
    }

    #[test]
    fn pem_search_skips_a_wrong_first_block() {
        let pem = "-----BEGIN X-----\n!-----END X-----\n-----BEGIN X-----\nQQ==\n-----END X-----";
        assert_eq!(pem_to_der(pem, "X").ok(), Some(b"A".to_vec()));
        assert!(pem_to_der("nothing", "X").is_err());
    }
}
