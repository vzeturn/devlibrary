//! Offline edge tokens (ADR 0011 slice 15): short-lived bearer tokens signed with Ed25519
//! that the edge verifies with nothing but the site's public keys, so LAN clients keep
//! working while the WAN is down.
//!
//! # Wire format, version 1
//!
//! ```text
//! dle1.<kid>.<payload>.<signature>
//! ```
//!
//! * `dle1`: the format and version. Any other prefix is refused (`unsupported_version`).
//! * `<kid>`: the key id, 1 to 16 characters of `[A-Za-z0-9_-]`.
//! * `<payload>`: base64url without padding of the binary claims below.
//! * `<signature>`: base64url without padding of the 64-byte Ed25519 signature (RFC 8032)
//!   over the ASCII bytes `dle1.<kid>.<payload>`, so the version and the key id are signed.
//!
//! The claims are a fixed sequence with no optional parts and no trailing bytes:
//!
//! | Field | Encoding |
//! |-------|----------|
//! | issued at | u64 big-endian, Unix seconds |
//! | expires at | u64 big-endian, Unix seconds, after issued at |
//! | tenant | u8 length (1..=64) + bytes |
//! | site | u8 length (1..=64) + bytes |
//! | subject | u8 length (1..=64) + bytes |
//! | scope count | u8 (0..=32) |
//! | each scope | u8 length (1..=64) + bytes |
//!
//! Every string is ASCII from `[A-Za-z0-9._:@/-]`. A binary layout leaves nothing to
//! interpret (no duplicate keys, number forms or escapes), so a minter in another language
//! produces the same bytes; `tests.rs` pins a golden token.

mod auth;
#[cfg(test)]
mod tests;

use std::fmt;

use dl_encoding::base64::URL_SAFE_NO_PAD;

pub use auth::OfflineTokenAuth;
pub use dl_ed25519::{SigningKey, VerifyingKey};

/// The version prefix of format 1.
pub const TOKEN_PREFIX: &str = "dle1";
/// The longest token string accepted; anything longer is refused before decoding.
pub const MAX_TOKEN_LEN: usize = 4096;
/// The longest tenant, site, subject or scope.
pub const MAX_FIELD_LEN: usize = 64;
/// The most scopes a token carries.
pub const MAX_SCOPES: usize = 32;
/// The longest key id.
pub const MAX_KID_LEN: usize = 16;
/// The most keys a [`SiteKeys`] holds: the current one and the one being rotated in or out.
pub const MAX_SITE_KEYS: usize = 2;

/// Why a token was refused (or could not be minted). [`TokenError::code`] is a short stable
/// code that is safe to log; no variant carries any part of the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenError {
    /// The request carries no token.
    Missing,
    /// The token is too long, not four dot-separated parts, not base64url, or its claims do
    /// not decode. The text says which part.
    Malformed(&'static str),
    /// The prefix is not `dle1`.
    UnsupportedVersion,
    /// The key id is not in the site's key set.
    UnknownKey,
    /// The signature does not verify under the named key.
    BadSignature,
    /// Signed for another tenant.
    WrongTenant,
    /// Signed for another site.
    WrongSite,
    /// Issued in the future (beyond the allowed clock skew).
    NotYetValid,
    /// Expired (beyond the allowed clock skew).
    Expired,
    /// Valid for longer than the verifier's maximum lifetime.
    LifetimeTooLong,
    /// Valid, but without the scope this edge requires: answered 403, not 401.
    MissingScope,
    /// Minting refused claims that would not verify; the text says which.
    InvalidClaims(&'static str),
}

impl TokenError {
    /// A short lower-case code such as `expired` or `bad_signature`.
    pub fn code(&self) -> &'static str {
        match self {
            TokenError::Missing => "missing",
            TokenError::Malformed(_) => "malformed",
            TokenError::UnsupportedVersion => "unsupported_version",
            TokenError::UnknownKey => "unknown_key",
            TokenError::BadSignature => "bad_signature",
            TokenError::WrongTenant => "wrong_tenant",
            TokenError::WrongSite => "wrong_site",
            TokenError::NotYetValid => "not_yet_valid",
            TokenError::Expired => "expired",
            TokenError::LifetimeTooLong => "lifetime_too_long",
            TokenError::MissingScope => "missing_scope",
            TokenError::InvalidClaims(_) => "invalid_claims",
        }
    }
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenError::Malformed(why) => write!(f, "edge token refused: malformed ({why})"),
            TokenError::InvalidClaims(why) => write!(f, "edge token claims invalid: {why}"),
            other => write!(f, "edge token refused: {}", other.code()),
        }
    }
}

impl std::error::Error for TokenError {}

/// What a token says: who, for which tenant and site, with which scopes, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TokenClaims {
    /// The tenant the token is for.
    pub tenant: String,
    /// The site (one edge server) the token is for.
    pub site: String,
    /// The user or device; never a secret.
    pub subject: String,
    /// Scopes and roles, in the order signed.
    pub scopes: Vec<String>,
    /// Unix seconds.
    pub issued_at: u64,
    /// Unix seconds; the token is valid strictly before this instant (plus skew).
    pub expires_at: u64,
}

impl TokenClaims {
    /// Claims without scopes; add them with [`TokenClaims::scope`].
    pub fn new(
        tenant: impl Into<String>,
        site: impl Into<String>,
        subject: impl Into<String>,
        issued_at: u64,
        expires_at: u64,
    ) -> TokenClaims {
        TokenClaims {
            tenant: tenant.into(),
            site: site.into(),
            subject: subject.into(),
            scopes: Vec::new(),
            issued_at,
            expires_at,
        }
    }

    /// Adds one scope.
    #[must_use]
    pub fn scope(mut self, scope: impl Into<String>) -> TokenClaims {
        self.scopes.push(scope.into());
        self
    }

    /// Whether `scope` is among the scopes (exact match).
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// The public keys an edge accepts, by key id: one, or two while a key is rotated.
#[derive(Debug, Clone)]
pub struct SiteKeys {
    keys: Vec<(String, VerifyingKey)>,
}

impl SiteKeys {
    /// A set with one key.
    ///
    /// # Errors
    /// [`TokenError::InvalidClaims`] for a key id that is empty, too long or not
    /// `[A-Za-z0-9_-]`.
    pub fn new(kid: impl Into<String>, key: VerifyingKey) -> Result<SiteKeys, TokenError> {
        SiteKeys { keys: Vec::new() }.with(kid, key)
    }

    /// Adds the second key (the next or the previous one).
    ///
    /// # Errors
    /// [`TokenError::InvalidClaims`] for a bad key id, a key id already present, or a third
    /// key.
    pub fn with(
        mut self,
        kid: impl Into<String>,
        key: VerifyingKey,
    ) -> Result<SiteKeys, TokenError> {
        let kid = kid.into();
        if !valid_kid(&kid) {
            return Err(TokenError::InvalidClaims("key id"));
        }
        if self.keys.iter().any(|(k, _)| *k == kid) {
            return Err(TokenError::InvalidClaims("duplicate key id"));
        }
        if self.keys.len() >= MAX_SITE_KEYS {
            return Err(TokenError::InvalidClaims("more than two site keys"));
        }
        self.keys.push((kid, key));
        Ok(self)
    }

    /// The key ids, in the order added.
    pub fn key_ids(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|(k, _)| k.as_str())
    }

    fn get(&self, kid: &str) -> Option<&VerifyingKey> {
        // Key ids are public, so an ordinary comparison is fine here.
        self.keys.iter().find(|(k, _)| k == kid).map(|(_, v)| v)
    }
}

/// Signs `claims` with `key` under key id `kid` (the hub or agent side, and tests).
///
/// The claims are checked like a verifier would check their shape, so a token that could
/// never verify is not minted; times and the lifetime cap are the verifier's business.
///
/// # Errors
/// [`TokenError::InvalidClaims`] naming the field that is empty, too long, outside
/// `[A-Za-z0-9._:@/-]`, or `expires_at` not after `issued_at`, or more than 32 scopes.
pub fn mint(key: &SigningKey, kid: &str, claims: &TokenClaims) -> Result<String, TokenError> {
    if !valid_kid(kid) {
        return Err(TokenError::InvalidClaims("key id"));
    }
    let payload = encode_claims(claims)?;
    let mut token = format!("{TOKEN_PREFIX}.{kid}.{}", URL_SAFE_NO_PAD.encode(&payload));
    let signature = key.sign(token.as_bytes());
    token.push('.');
    token.push_str(&URL_SAFE_NO_PAD.encode(signature));
    Ok(token)
}

/// Checks the signature of `token` against `keys` and returns its claims. Nothing about
/// the claims is checked here except their encoding; [`OfflineTokenAuth`] adds tenant,
/// site, time and scope checks.
///
/// The signature is checked before the claims are decoded, so a forged token never reaches
/// the claims decoder.
///
/// # Errors
/// [`TokenError::Malformed`], [`TokenError::UnsupportedVersion`],
/// [`TokenError::UnknownKey`] or [`TokenError::BadSignature`].
pub fn verify_signature(token: &str, keys: &SiteKeys) -> Result<TokenClaims, TokenError> {
    if token.len() > MAX_TOKEN_LEN {
        return Err(TokenError::Malformed("too long"));
    }
    let mut parts = token.split('.');
    let (Some(prefix), Some(kid), Some(payload_b64), Some(sig_b64), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(TokenError::Malformed("not four parts"));
    };
    if prefix != TOKEN_PREFIX {
        return Err(TokenError::UnsupportedVersion);
    }
    if !valid_kid(kid) {
        return Err(TokenError::Malformed("key id"));
    }
    let key = keys.get(kid).ok_or(TokenError::UnknownKey)?;
    let signature = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| TokenError::Malformed("signature encoding"))?;
    let signature: [u8; 64] = signature
        .try_into()
        .map_err(|_| TokenError::Malformed("signature length"))?;
    // The signed text is the token up to the last dot: prefix, kid and payload as received.
    let signed_len = prefix.len() + 1 + kid.len() + 1 + payload_b64.len();
    let signed = token
        .get(..signed_len)
        .ok_or(TokenError::Malformed("not four parts"))?;
    key.verify(signed.as_bytes(), &signature)
        .map_err(|_| TokenError::BadSignature)?;
    let payload = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| TokenError::Malformed("payload encoding"))?;
    decode_claims(&payload)
}

fn valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_KID_LEN
        && kid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `s` is a usable tenant, site, subject or scope.
pub(crate) fn valid_field(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_FIELD_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:@/-".contains(&b))
}

fn encode_claims(c: &TokenClaims) -> Result<Vec<u8>, TokenError> {
    if c.expires_at <= c.issued_at {
        return Err(TokenError::InvalidClaims("expires_at not after issued_at"));
    }
    if c.scopes.len() > MAX_SCOPES {
        return Err(TokenError::InvalidClaims("more than 32 scopes"));
    }
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&c.issued_at.to_be_bytes());
    out.extend_from_slice(&c.expires_at.to_be_bytes());
    for (value, name) in [
        (&c.tenant, "tenant"),
        (&c.site, "site"),
        (&c.subject, "subject"),
    ] {
        push_field(&mut out, value, name)?;
    }
    // Bounded by MAX_SCOPES (32) just above, so the cast cannot truncate.
    out.push(c.scopes.len() as u8);
    for scope in &c.scopes {
        push_field(&mut out, scope, "scope")?;
    }
    Ok(out)
}

fn push_field(out: &mut Vec<u8>, value: &str, name: &'static str) -> Result<(), TokenError> {
    if !valid_field(value) {
        return Err(TokenError::InvalidClaims(name));
    }
    // valid_field caps the length at 64, so it fits a u8.
    out.push(value.len() as u8);
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

/// A cursor over the claims bytes; every read is bounds-checked.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], TokenError> {
        if self.rest.len() < n {
            return Err(TokenError::Malformed("claims truncated"));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, TokenError> {
        Ok(self.take(1)?[0])
    }

    fn u64(&mut self) -> Result<u64, TokenError> {
        let mut b = [0u8; 8];
        b.copy_from_slice(self.take(8)?);
        Ok(u64::from_be_bytes(b))
    }

    fn field(&mut self) -> Result<String, TokenError> {
        let len = usize::from(self.u8()?);
        let bytes = self.take(len)?;
        let s = std::str::from_utf8(bytes).map_err(|_| TokenError::Malformed("claims text"))?;
        if !valid_field(s) {
            return Err(TokenError::Malformed("claims text"));
        }
        Ok(s.to_owned())
    }
}

fn decode_claims(bytes: &[u8]) -> Result<TokenClaims, TokenError> {
    let mut r = Reader { rest: bytes };
    let issued_at = r.u64()?;
    let expires_at = r.u64()?;
    let tenant = r.field()?;
    let site = r.field()?;
    let subject = r.field()?;
    let count = usize::from(r.u8()?);
    if count > MAX_SCOPES {
        return Err(TokenError::Malformed("too many scopes"));
    }
    let mut scopes = Vec::with_capacity(count);
    for _ in 0..count {
        scopes.push(r.field()?);
    }
    if !r.rest.is_empty() {
        return Err(TokenError::Malformed("trailing bytes"));
    }
    if expires_at <= issued_at {
        return Err(TokenError::Malformed("expires_at not after issued_at"));
    }
    Ok(TokenClaims {
        tenant,
        site,
        subject,
        scopes,
        issued_at,
        expires_at,
    })
}
