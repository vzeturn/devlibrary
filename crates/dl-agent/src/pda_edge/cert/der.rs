//! The little DER this module needs: a PKCS#10 request and a PKCS#8 key to write, and the
//! name, key and expiry of an issued certificate to read.

use dl_encoding::base64::STANDARD;
use dl_hash::{Digest, Sha256};

const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
/// GeneralName dNSName, `[2] IMPLICIT IA5String`.
const DNS_NAME: u8 = 0x82;

const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_EXTENSION_REQUEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];

pub(super) fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![tag];
    if len < 128 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let used = &bytes[bytes.iter().take_while(|b| **b == 0).count()..];
        out.push(0x80 | used.len() as u8);
        out.extend_from_slice(used);
    }
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

/// An unsigned big-endian number as a DER INTEGER.
fn unsigned(value: &[u8]) -> Vec<u8> {
    let zeros = value.iter().take_while(|b| **b == 0).count();
    let v = &value[zeros.min(value.len().saturating_sub(1))..];
    if v.first().is_some_and(|b| b & 0x80 != 0) {
        tlv(INTEGER, &[&[0], v])
    } else {
        tlv(INTEGER, &[v])
    }
}

/// The SubjectPublicKeyInfo of a P-256 public key.
pub(super) fn spki(x: &[u8; 32], y: &[u8; 32]) -> Vec<u8> {
    let algorithm = tlv(
        SEQUENCE,
        &[&tlv(OID, &[OID_EC_PUBLIC_KEY]), &tlv(OID, &[OID_P256])],
    );
    tlv(SEQUENCE, &[&algorithm, &tlv(BIT_STRING, &[&[0, 4], x, y])])
}

/// The part of a request that gets signed: an empty subject, the key and exactly one name.
pub(super) fn request_info(name: &str, x: &[u8; 32], y: &[u8; 32]) -> Vec<u8> {
    let names = tlv(SEQUENCE, &[&tlv(DNS_NAME, &[name.as_bytes()])]);
    let san = tlv(
        SEQUENCE,
        &[&tlv(OID, &[OID_SAN]), &tlv(OCTET_STRING, &[&names])],
    );
    let attribute = tlv(
        SEQUENCE,
        &[
            &tlv(OID, &[OID_EXTENSION_REQUEST]),
            &tlv(SET, &[&tlv(SEQUENCE, &[&san])]),
        ],
    );
    tlv(
        SEQUENCE,
        &[
            &tlv(INTEGER, &[&[0]]),
            &tlv(SEQUENCE, &[]),
            &spki(x, y),
            &tlv(0xa0, &[&attribute]),
        ],
    )
}

/// The PEM request: `info` plus its ECDSA-SHA256 signature given as `r || s`.
pub(super) fn request_pem(info: &[u8], signature: &[u8; 64]) -> String {
    let rs = tlv(
        SEQUENCE,
        &[&unsigned(&signature[..32]), &unsigned(&signature[32..])],
    );
    let algorithm = tlv(SEQUENCE, &[&tlv(OID, &[OID_ECDSA_SHA256])]);
    let csr = tlv(
        SEQUENCE,
        &[info, &algorithm, &tlv(BIT_STRING, &[&[0], &rs])],
    );
    pem("CERTIFICATE REQUEST", &csr)
}

/// The digest a request signature is made over.
pub(super) fn digest(info: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(Sha256::digest(info).as_ref());
    out
}

/// The unencrypted PKCS#8 form Kestrel reads.
pub(super) fn private_key_pem(d: &[u8; 32], x: &[u8; 32], y: &[u8; 32]) -> String {
    let algorithm = tlv(
        SEQUENCE,
        &[&tlv(OID, &[OID_EC_PUBLIC_KEY]), &tlv(OID, &[OID_P256])],
    );
    let ec = tlv(
        SEQUENCE,
        &[
            &tlv(INTEGER, &[&[1]]),
            &tlv(OCTET_STRING, &[d]),
            &tlv(0xa1, &[&tlv(BIT_STRING, &[&[0, 4], x, y])]),
        ],
    );
    let key = tlv(
        SEQUENCE,
        &[
            &tlv(INTEGER, &[&[0]]),
            &algorithm,
            &tlv(OCTET_STRING, &[&ec]),
        ],
    );
    pem("PRIVATE KEY", &key)
}

pub(super) fn pem(label: &str, der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.extend(line.iter().map(|b| char::from(*b)));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// What the module checks before it installs a certificate.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Leaf {
    pub spki: Vec<u8>,
    pub names: Vec<String>,
    /// Unix seconds.
    pub not_after: u64,
}

#[derive(Clone, Copy)]
struct Node<'a> {
    tag: u8,
    body: &'a [u8],
    raw: &'a [u8],
}

fn elements(mut input: &[u8]) -> Option<Vec<Node<'_>>> {
    let mut out = Vec::new();
    while !input.is_empty() {
        let tag = input[0];
        let first = *input.get(1)?;
        let (len, header) = if first < 128 {
            (usize::from(first), 2)
        } else {
            let n = usize::from(first & 0x7f);
            if n == 0 || n > 3 {
                return None;
            }
            let bytes = input.get(2..2 + n)?;
            let len = bytes.iter().fold(0, |l, b| (l << 8) | usize::from(*b));
            (len, 2 + n)
        };
        let end = header + len;
        let raw = input.get(..end)?;
        out.push(Node {
            tag,
            body: &raw[header..],
            raw,
        });
        input = &input[end..];
    }
    Some(out)
}

/// The children of the one SEQUENCE that `input` is.
fn sequence(input: &[u8]) -> Option<Vec<Node<'_>>> {
    match elements(input)?.as_slice() {
        [one] if one.tag == SEQUENCE => elements(one.body),
        _ => None,
    }
}

/// The first certificate of a PEM chain.
pub(super) fn leaf(chain: &str) -> Option<Leaf> {
    let (_, rest) = chain.split_once("-----BEGIN CERTIFICATE-----")?;
    let (body, _) = rest.split_once("-----END CERTIFICATE-----")?;
    let b64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = STANDARD.decode(&b64).ok()?;
    let certificate = sequence(&der)?;
    let tbs = elements(certificate.first()?.body)?;
    // [0] version is optional; then serial, algorithm, issuer, validity, subject, key.
    let skip = usize::from(tbs.first()?.tag == 0xa0);
    let validity = elements(tbs.get(skip + 3)?.body)?;
    let not_after = unix_time(validity.get(1)?)?;
    let spki = tbs.get(skip + 5)?.raw.to_vec();
    let mut names = Vec::new();
    if let Some(extensions) = tbs.iter().find(|n| n.tag == 0xa3) {
        for extension in sequence(extensions.body)? {
            let parts = elements(extension.body)?;
            if parts.first()?.body != OID_SAN {
                continue;
            }
            for name in sequence(parts.last()?.body)? {
                if name.tag == DNS_NAME {
                    names.push(String::from_utf8(name.body.to_vec()).ok()?);
                }
            }
        }
    }
    Some(Leaf {
        spki,
        names,
        not_after,
    })
}

/// `YYMMDDHHMMSSZ` or `YYYYMMDDHHMMSSZ` as unix seconds.
fn unix_time(node: &Node<'_>) -> Option<u64> {
    let text = std::str::from_utf8(node.body).ok()?.strip_suffix('Z')?;
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match (node.tag, text.len()) {
        (UTC_TIME, 12) => {
            let yy: u64 = text[..2].parse().ok()?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &text[2..])
        }
        (GENERALIZED_TIME, 14) => (text[..4].parse().ok()?, &text[4..]),
        _ => return None,
    };
    let two = |i: usize| rest[i..i + 2].parse::<u64>().ok();
    let (month, day, hour, minute, second) = (two(0)?, two(2)?, two(4)?, two(6)?, two(8)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01, counting years from March so the leap day comes last.
    let y = if month <= 2 { year - 1 } else { year };
    let m = (month + 9) % 12;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    let days = days.checked_sub(719_468)?;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}
