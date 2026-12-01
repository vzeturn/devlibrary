//! Unit tests: format, minting, every refusal path, request extraction, and a no-panic run
//! over mutated tokens.

use std::time::Duration;

use dl_encoding::base64::URL_SAFE_NO_PAD;
use dl_http::{Headers, Method};

use super::*;
use crate::{Authenticator, Denial, Request};

const NOW: u64 = 1_800_000_000;
const TENANT: &str = "tenant-a";
const SITE: &str = "site-1";

fn key(n: u8) -> SigningKey {
    SigningKey::from_seed(&[n; 32])
}

fn claims() -> TokenClaims {
    TokenClaims::new(TENANT, SITE, "cashier-7", NOW - 10, NOW + 600)
        .scope("pos.order")
        .scope("role:cashier")
}

fn keys() -> SiteKeys {
    SiteKeys::new("k1", key(1).verifying_key()).unwrap()
}

fn auth() -> OfflineTokenAuth {
    OfflineTokenAuth::new(TENANT, SITE, keys())
        .unwrap()
        .with_clock(|| NOW)
}

fn token(c: &TokenClaims) -> String {
    mint(&key(1), "k1", c).unwrap()
}

/// Signs arbitrary payload bytes, to reach the claims decoder with bytes `mint` refuses.
fn sign_raw(payload: &[u8]) -> String {
    sign_text(&format!("dle1.k1.{}", URL_SAFE_NO_PAD.encode(payload)))
}

fn sign_text(signed: &str) -> String {
    let sig = key(1).sign(signed.as_bytes());
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(sig))
}

/// The claims bytes laid out by hand from the format table, not by `encode_claims`.
fn payload(iat: u64, exp: u64, fields: &[&str], scopes: &[&str]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&iat.to_be_bytes());
    p.extend_from_slice(&exp.to_be_bytes());
    for f in fields {
        p.push(f.len() as u8);
        p.extend_from_slice(f.as_bytes());
    }
    p.push(scopes.len() as u8);
    for s in scopes {
        p.push(s.len() as u8);
        p.extend_from_slice(s.as_bytes());
    }
    p
}

fn request(headers: &[(&str, &str)], query: Option<&str>) -> Request {
    let mut h = Headers::new();
    for (n, v) in headers {
        h.append(n, v).unwrap();
    }
    Request {
        method: Method::Get,
        target: "/edge/v1/ws".into(),
        path: "/edge/v1/ws".into(),
        query: query.map(str::to_owned),
        headers: h,
        body: Vec::new(),
        peer: "127.0.0.1:1".parse().unwrap(),
    }
}

#[test]
fn a_minted_token_verifies_and_keeps_every_claim() {
    let c = claims();
    assert_eq!(auth().verify_at(&token(&c), NOW), Ok(c));
}

#[test]
fn the_payload_is_the_documented_byte_layout() {
    let t = token(&claims());
    let part = t.split('.').nth(2).unwrap();
    let expected = payload(
        NOW - 10,
        NOW + 600,
        &[TENANT, SITE, "cashier-7"],
        &["pos.order", "role:cashier"],
    );
    assert_eq!(URL_SAFE_NO_PAD.decode(part).unwrap(), expected);
    // A hand-built payload signed by hand verifies like a minted one.
    assert_eq!(auth().verify_at(&sign_raw(&expected), NOW), Ok(claims()));
}

/// Pins the wire format for minters in other languages. The signature was checked with
/// `openssl pkeyutl -verify -rawin` against the public key of seed `07 * 32` (see the
/// slice 15 report).
#[test]
fn golden_token() {
    let c = TokenClaims::new("t1", "s1", "u1", 1_000, 2_000).scope("a");
    let t = mint(&key(7), "k7", &c).unwrap();
    assert_eq!(t, GOLDEN);
    let keys = SiteKeys::new("k7", key(7).verifying_key()).unwrap();
    assert_eq!(verify_signature(GOLDEN, &keys), Ok(c));
}

const GOLDEN: &str = "dle1.k7.AAAAAAAAA-gAAAAAAAAH0AJ0MQJzMQJ1MQEBYQ.\
                      _kL9prtnx21Jgt1S1JpjQ5eUogkX2PQ_9Bjg7GR7l7cVXpGD5sU0oapc5NuxTZqYlkDEfPlMymH9O8BJhHUwDQ";

#[test]
fn non_canonical_base64_is_not_a_second_spelling() {
    // The last character of the signature carries 4 unused bits: "DR" decodes to the same
    // bytes as "DQ" in a lenient decoder. A second spelling of a valid token would get its
    // own rate-limit bucket, so it must not verify.
    let keys = SiteKeys::new("k7", key(7).verifying_key()).unwrap();
    let alt = GOLDEN.replace("wDQ", "wDR");
    assert!(verify_signature(&alt, &keys).is_err());
}

#[test]
fn either_of_two_rotation_keys_verifies() {
    let set = keys().with("k2", key(2).verifying_key()).unwrap();
    let a = auth().keys(set);
    assert!(
        a.verify_at(&mint(&key(1), "k1", &claims()).unwrap(), NOW)
            .is_ok()
    );
    assert!(
        a.verify_at(&mint(&key(2), "k2", &claims()).unwrap(), NOW)
            .is_ok()
    );
    // The right key under the wrong id does not.
    assert_eq!(
        a.verify_at(&mint(&key(2), "k1", &claims()).unwrap(), NOW),
        Err(TokenError::BadSignature)
    );
}

#[test]
fn the_key_set_holds_two_distinct_well_named_keys() {
    let k = key(3).verifying_key();
    let two = keys().with("k2", k).unwrap();
    assert!(matches!(
        two.clone().with("k3", k),
        Err(TokenError::InvalidClaims(_))
    ));
    assert!(matches!(
        keys().with("k1", k),
        Err(TokenError::InvalidClaims(_))
    ));
    for bad in ["", "k.1", "k 1", "kkkkkkkkkkkkkkkkk", "ключ"] {
        assert!(SiteKeys::new(bad, k).is_err(), "{bad:?}");
    }
    assert_eq!(two.key_ids().collect::<Vec<_>>(), ["k1", "k2"]);
}

#[test]
fn structural_garbage_is_malformed() {
    let good = token(&claims());
    let parts: Vec<&str> = good.split('.').collect();
    let long = format!("{good}{}", "A".repeat(MAX_TOKEN_LEN));
    let cases = [
        String::new(),
        "dle1".into(),
        format!("dle1.k1.{}", parts[2]),
        format!("{good}.extra"),
        format!("dle1.k1.{}.{}=", parts[2], parts[3]),
        format!("dle1.k1.{}.{}", parts[2], &parts[3][..40]),
        format!("dle1.k1.{}.{}AA", parts[2], parts[3]),
        format!("dle1.k1.{}.@@", parts[2]),
        format!("dle1.k!.{}.{}", parts[2], parts[3]),
        format!("dle1..{}.{}", parts[2], parts[3]),
        long,
    ];
    for t in &cases {
        assert!(
            matches!(auth().verify_at(t, NOW), Err(TokenError::Malformed(_))),
            "{t:?}"
        );
    }
}

#[test]
fn another_version_is_refused_before_anything_else() {
    let good = token(&claims());
    for prefix in ["dle2", "DLE1", "dle0", "jwt"] {
        let t = good.replacen("dle1", prefix, 1);
        assert_eq!(
            auth().verify_at(&t, NOW),
            Err(TokenError::UnsupportedVersion)
        );
    }
}

#[test]
fn an_unknown_key_id_is_refused() {
    let t = mint(&key(1), "k9", &claims()).unwrap();
    assert_eq!(auth().verify_at(&t, NOW), Err(TokenError::UnknownKey));
}

#[test]
fn a_tampered_or_foreign_signature_is_refused() {
    let good = token(&claims());
    let parts: Vec<&str> = good.split('.').collect();
    // Another payload under the original signature (subject changed to cashier-8).
    let mut c = claims();
    c.subject = "cashier-8".into();
    let other = token(&c);
    let swapped = format!("dle1.k1.{}.{}", other.split('.').nth(2).unwrap(), parts[3]);
    assert_eq!(
        auth().verify_at(&swapped, NOW),
        Err(TokenError::BadSignature)
    );
    // Signed by a key the site does not hold, under its key id.
    let foreign = mint(&key(9), "k1", &claims()).unwrap();
    assert_eq!(
        auth().verify_at(&foreign, NOW),
        Err(TokenError::BadSignature)
    );
    // A flipped bit in the signature.
    let mut sig = URL_SAFE_NO_PAD.decode(parts[3]).unwrap();
    sig[0] ^= 1;
    let flipped = format!("dle1.k1.{}.{}", parts[2], URL_SAFE_NO_PAD.encode(sig));
    assert_eq!(
        auth().verify_at(&flipped, NOW),
        Err(TokenError::BadSignature)
    );
}

#[test]
fn signed_but_undecodable_claims_are_malformed() {
    let good = payload(NOW, NOW + 60, &[TENANT, SITE, "u"], &[]);
    let mut trailing = good.clone();
    trailing.push(0);
    let truncated = &good[..good.len() - 2];
    let mut too_many = payload(NOW, NOW + 60, &[TENANT, SITE, "u"], &[]);
    *too_many.last_mut().unwrap() = 33;
    let cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        trailing,
        truncated.to_vec(),
        too_many,
        payload(NOW, NOW, &[TENANT, SITE, "u"], &[]),
        payload(NOW, NOW + 60, &[TENANT, SITE, ""], &[]),
        payload(NOW, NOW + 60, &[TENANT, SITE, "a b"], &[]),
        payload(NOW, NOW + 60, &[TENANT, SITE, "é"], &[]),
        payload(NOW, NOW + 60, &[TENANT, SITE, "u"], &["x\u{0}"]),
    ];
    for p in &cases {
        assert!(
            matches!(
                auth().verify_at(&sign_raw(p), NOW),
                Err(TokenError::Malformed(_))
            ),
            "{p:?}"
        );
    }
    // A payload part that is not base64url, correctly signed.
    let t = sign_text("dle1.k1.!!");
    assert_eq!(
        auth().verify_at(&t, NOW),
        Err(TokenError::Malformed("payload encoding"))
    );
}

#[test]
fn wrong_tenant_and_wrong_site_are_refused() {
    let mut c = claims();
    c.tenant = "tenant-b".into();
    assert_eq!(
        auth().verify_at(&token(&c), NOW),
        Err(TokenError::WrongTenant)
    );
    let mut c = claims();
    c.site = "site-2".into();
    assert_eq!(
        auth().verify_at(&token(&c), NOW),
        Err(TokenError::WrongSite)
    );
}

#[test]
fn time_bounds_honour_the_clock_skew() {
    let a = auth(); // skew 60 s
    let future = TokenClaims::new(TENANT, SITE, "u", NOW + 61, NOW + 600);
    assert_eq!(
        a.verify_at(&token(&future), NOW),
        Err(TokenError::NotYetValid)
    );
    let edge = TokenClaims::new(TENANT, SITE, "u", NOW + 60, NOW + 600);
    assert!(a.verify_at(&token(&edge), NOW).is_ok());

    let c = TokenClaims::new(TENANT, SITE, "u", NOW - 600, NOW);
    let t = token(&c);
    assert!(a.verify_at(&t, NOW + 59).is_ok());
    assert_eq!(a.verify_at(&t, NOW + 60), Err(TokenError::Expired));
    assert_eq!(a.verify_at(&t, u64::MAX), Err(TokenError::Expired));
    let strict = auth().clock_skew(Duration::ZERO);
    assert_eq!(strict.verify_at(&t, NOW), Err(TokenError::Expired));
    assert!(strict.verify_at(&t, NOW - 1).is_ok());
}

#[test]
fn a_lifetime_over_the_cap_is_refused() {
    let a = auth().max_lifetime(Duration::from_secs(3600));
    let ok = TokenClaims::new(TENANT, SITE, "u", NOW - 10, NOW - 10 + 3600);
    assert!(a.verify_at(&token(&ok), NOW).is_ok());
    let long = TokenClaims::new(TENANT, SITE, "u", NOW - 10, NOW - 10 + 3601);
    assert_eq!(
        a.verify_at(&token(&long), NOW),
        Err(TokenError::LifetimeTooLong)
    );
    // The default cap is 12 h.
    let day = TokenClaims::new(TENANT, SITE, "u", NOW, NOW + 24 * 3600);
    assert_eq!(
        auth().verify_at(&token(&day), NOW),
        Err(TokenError::LifetimeTooLong)
    );
}

#[test]
fn a_missing_required_scope_is_forbidden_not_unauthorized() {
    let t = token(&claims());
    let a = auth().require_scope("pos.admin");
    assert_eq!(a.verify_at(&t, NOW), Err(TokenError::MissingScope));
    let req = request(&[("Authorization", &format!("Bearer {t}"))], None);
    assert_eq!(a.authenticate(&req), Err(Denial::Forbidden));
    assert!(auth().require_scope("pos.order").authenticate(&req).is_ok());
}

#[test]
fn every_other_refusal_is_unauthorized() {
    let req = request(&[("Authorization", "Bearer dle1.k1.x.y")], None);
    assert_eq!(auth().authenticate(&req), Err(Denial::Unauthorized));
    assert_eq!(
        auth().authenticate(&request(&[], None)),
        Err(Denial::Unauthorized)
    );
}

#[test]
fn a_bearer_header_maps_to_the_principal() {
    let t = token(&claims());
    let p = auth()
        .check(&request(&[("Authorization", &format!("Bearer {t}"))], None))
        .unwrap();
    assert_eq!(p.subject, "cashier-7");
    assert_eq!(p.tenant.as_deref(), Some(TENANT));
    assert_eq!(p.site.as_deref(), Some(SITE));
    assert_eq!(p.scopes, ["pos.order", "role:cashier"]);
    assert!(p.has_scope("role:cashier") && !p.has_scope("role"));
    assert_eq!(p.expires_at, Some(NOW + 600));
}

#[test]
fn the_query_token_counts_only_on_a_websocket_upgrade() {
    let t = token(&claims());
    let q = format!("x=1&access_token={t}");
    let ws = [("Upgrade", "websocket")];
    assert!(auth().check(&request(&ws, Some(&q))).is_ok());
    assert_eq!(
        auth().check(&request(&[], Some(&q))),
        Err(TokenError::Missing)
    );
    // Two tokens, a repeated parameter, an encoded or empty value.
    let both = [
        ("Upgrade", "websocket"),
        ("Authorization", &*format!("Bearer {t}")),
    ];
    let refused = [
        (&both[..], q.clone()),
        (&ws[..], format!("access_token={t}&access_token={t}")),
        (&ws[..], format!("access_token={}", t.replace('.', "%2E"))),
        (&ws[..], "access_token=".into()),
    ];
    for (h, q) in refused {
        assert!(
            matches!(
                auth().check(&request(h, Some(&q))),
                Err(TokenError::Malformed(_))
            ),
            "{q}"
        );
    }
    // A parameter that only starts with the name is not the token.
    assert_eq!(
        auth().check(&request(&ws, Some(&format!("access_tokens={t}")))),
        Err(TokenError::Missing)
    );
}

#[test]
fn mint_refuses_claims_that_could_never_verify() {
    let base = || TokenClaims::new(TENANT, SITE, "u", NOW, NOW + 60);
    let mut cases = vec![
        TokenClaims::new("", SITE, "u", NOW, NOW + 60),
        TokenClaims::new(TENANT, "si te", "u", NOW, NOW + 60),
        TokenClaims::new(TENANT, SITE, "x".repeat(65), NOW, NOW + 60),
        TokenClaims::new(TENANT, SITE, "u", NOW, NOW),
        TokenClaims::new(TENANT, SITE, "u", NOW, NOW - 1),
        base().scope("bad scope"),
    ];
    let mut many = base();
    for i in 0..33 {
        many = many.scope(format!("s{i}"));
    }
    cases.push(many);
    for c in &cases {
        assert!(
            matches!(mint(&key(1), "k1", c), Err(TokenError::InvalidClaims(_))),
            "{c:?}"
        );
    }
    assert!(mint(&key(1), "k.1", &base()).is_err());
    // 64 characters and 32 scopes are the limits, not past them.
    let mut full = TokenClaims::new(TENANT, SITE, "x".repeat(64), NOW, NOW + 60);
    for i in 0..32 {
        full = full.scope(format!("{i:0>64}"));
    }
    let t = mint(&key(1), "k1", &full).unwrap();
    assert!(t.len() <= MAX_TOKEN_LEN);
    assert_eq!(auth().verify_at(&t, NOW), Ok(full));
}

#[test]
fn the_authenticator_refuses_an_unusable_tenant_or_site() {
    assert!(OfflineTokenAuth::new("", SITE, keys()).is_err());
    assert!(OfflineTokenAuth::new(TENANT, "a b", keys()).is_err());
}

#[test]
fn errors_name_no_part_of_the_token() {
    let t = token(&claims());
    let e = auth()
        .verify_at(&t.replacen("dle1", "dle2", 1), NOW)
        .unwrap_err();
    assert_eq!(e.code(), "unsupported_version");
    assert!(!e.to_string().contains("k1"));
    let dbg = format!("{:?}", auth());
    assert!(dbg.contains("k1") && dbg.contains(TENANT));
}

/// A deterministic xorshift run (no external RNG): mutated tokens never panic and never
/// verify unless unchanged.
#[test]
fn mutated_tokens_never_panic_or_verify() {
    let good = token(&claims()).into_bytes();
    let a = auth();
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..3000 {
        let mut t = good.clone();
        for _ in 0..1 + next() % 3 {
            let i = (next() as usize) % t.len();
            match next() % 3 {
                0 => t[i] = (next() & 0x7f) as u8,
                1 => {
                    t.remove(i);
                }
                _ => t.insert(i, b"A.-_%\x00"[(next() % 6) as usize]),
            }
        }
        let Ok(s) = String::from_utf8(t) else {
            continue;
        };
        if s.as_bytes() != good.as_slice() {
            assert!(a.verify_at(&s, NOW).is_err(), "{s}");
        }
    }
}
