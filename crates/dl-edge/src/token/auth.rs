//! [`OfflineTokenAuth`]: the [`Authenticator`] that verifies edge tokens with no network.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{SiteKeys, TokenClaims, TokenError, valid_field, verify_signature};
use crate::{Authenticator, Denial, Principal, Request};

/// The query parameter that carries the token on a WebSocket upgrade (browsers cannot set
/// `Authorization` there).
pub const QUERY_PARAM: &str = "access_token";

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Verifies `dle1` edge tokens fully offline against the site's public keys and maps a
/// valid one to a [`Principal`] (subject, tenant, site, scopes, expiry).
///
/// A token is accepted when, in this order: it is at most 4 KiB and well formed, its
/// version is `dle1`, its key id is in the [`SiteKeys`], the Ed25519 signature verifies,
/// the claims decode, tenant and site equal this edge's, it is not issued in the future
/// and not expired (both with `clock_skew`, default 60 s), its lifetime is at most
/// `max_lifetime` (default 12 h) and, when set, it has the required scope. Every failure is
/// 401 except a missing scope, which is 403.
///
/// The token is read from `Authorization: Bearer`, or, on a WebSocket upgrade only, from
/// the `access_token` query parameter. A request carrying both is refused.
#[derive(Clone)]
pub struct OfflineTokenAuth {
    tenant: String,
    site: String,
    keys: SiteKeys,
    clock_skew: u64,
    max_lifetime: u64,
    required_scope: Option<String>,
    clock: Clock,
}

impl fmt::Debug for OfflineTokenAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OfflineTokenAuth")
            .field("tenant", &self.tenant)
            .field("site", &self.site)
            .field("keys", &self.keys.key_ids().collect::<Vec<_>>())
            .field("clock_skew", &self.clock_skew)
            .field("max_lifetime", &self.max_lifetime)
            .field("required_scope", &self.required_scope)
            .finish_non_exhaustive()
    }
}

impl OfflineTokenAuth {
    /// Default allowed clock difference between the minter and this edge.
    pub const DEFAULT_CLOCK_SKEW: Duration = Duration::from_secs(60);
    /// Default longest accepted lifetime (`expires_at - issued_at`): one long shift.
    pub const DEFAULT_MAX_LIFETIME: Duration = Duration::from_secs(12 * 3600);

    /// An authenticator for this edge's `tenant` and `site`, using the system clock.
    ///
    /// # Errors
    /// [`TokenError::InvalidClaims`] when `tenant` or `site` could never appear in a token
    /// (empty, longer than 64, or outside `[A-Za-z0-9._:@/-]`).
    pub fn new(
        tenant: impl Into<String>,
        site: impl Into<String>,
        keys: SiteKeys,
    ) -> Result<OfflineTokenAuth, TokenError> {
        let (tenant, site) = (tenant.into(), site.into());
        if !valid_field(&tenant) {
            return Err(TokenError::InvalidClaims("tenant"));
        }
        if !valid_field(&site) {
            return Err(TokenError::InvalidClaims("site"));
        }
        Ok(OfflineTokenAuth {
            tenant,
            site,
            keys,
            clock_skew: Self::DEFAULT_CLOCK_SKEW.as_secs(),
            max_lifetime: Self::DEFAULT_MAX_LIFETIME.as_secs(),
            required_scope: None,
            clock: Arc::new(system_now),
        })
    }

    /// Sets the allowed clock skew (whole seconds are used).
    #[must_use]
    pub fn clock_skew(mut self, skew: Duration) -> OfflineTokenAuth {
        self.clock_skew = skew.as_secs();
        self
    }

    /// Sets the longest accepted lifetime (whole seconds are used).
    #[must_use]
    pub fn max_lifetime(mut self, lifetime: Duration) -> OfflineTokenAuth {
        self.max_lifetime = lifetime.as_secs();
        self
    }

    /// Requires `scope` in every token (else 403).
    #[must_use]
    pub fn require_scope(mut self, scope: impl Into<String>) -> OfflineTokenAuth {
        self.required_scope = Some(scope.into());
        self
    }

    /// Replaces the clock (Unix seconds); for tests and for a trusted time source.
    #[must_use]
    pub fn with_clock(
        mut self,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> OfflineTokenAuth {
        self.clock = Arc::new(clock);
        self
    }

    /// Replaces the key set, e.g. after a rotation.
    #[must_use]
    pub fn keys(mut self, keys: SiteKeys) -> OfflineTokenAuth {
        self.keys = keys;
        self
    }

    /// Verifies `token` as of `now` (Unix seconds) and returns its claims.
    ///
    /// # Errors
    /// The [`TokenError`] naming the first check that failed.
    pub fn verify_at(&self, token: &str, now: u64) -> Result<TokenClaims, TokenError> {
        let claims = verify_signature(token, &self.keys)?;
        if claims.tenant != self.tenant {
            return Err(TokenError::WrongTenant);
        }
        if claims.site != self.site {
            return Err(TokenError::WrongSite);
        }
        if claims.issued_at > now.saturating_add(self.clock_skew) {
            return Err(TokenError::NotYetValid);
        }
        if now >= claims.expires_at.saturating_add(self.clock_skew) {
            return Err(TokenError::Expired);
        }
        // decode_claims guarantees expires_at > issued_at.
        if claims.expires_at - claims.issued_at > self.max_lifetime {
            return Err(TokenError::LifetimeTooLong);
        }
        if let Some(scope) = &self.required_scope
            && !claims.has_scope(scope)
        {
            return Err(TokenError::MissingScope);
        }
        Ok(claims)
    }

    /// Verifies `token` with the configured clock.
    ///
    /// # Errors
    /// As [`OfflineTokenAuth::verify_at`].
    pub fn verify(&self, token: &str) -> Result<TokenClaims, TokenError> {
        self.verify_at(token, (self.clock)())
    }

    /// Finds the token in `request`, verifies it and maps it to a [`Principal`]. Use this
    /// instead of [`Authenticator::authenticate`] to log why a request was refused
    /// ([`TokenError::code`]).
    ///
    /// # Errors
    /// [`TokenError::Missing`], [`TokenError::Malformed`] for two tokens or an unusable query
    /// value, else as [`OfflineTokenAuth::verify_at`].
    pub fn check(&self, request: &Request) -> Result<Principal, TokenError> {
        let token = token_of(request)?;
        let claims = self.verify(token)?;
        let mut principal = Principal::new(claims.subject);
        principal.tenant = Some(claims.tenant);
        principal.site = Some(claims.site);
        principal.scopes = claims.scopes;
        principal.expires_at = Some(claims.expires_at);
        Ok(principal)
    }
}

impl Authenticator for OfflineTokenAuth {
    fn authenticate(&self, request: &Request) -> Result<Principal, Denial> {
        self.check(request).map_err(|e| match e {
            TokenError::MissingScope => Denial::Forbidden,
            _ => Denial::Unauthorized,
        })
    }
}

fn system_now() -> u64 {
    // A clock before 1970 reads as 0: every token is then "not yet valid" (fails closed).
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_websocket_upgrade(request: &Request) -> bool {
    request
        .header("upgrade")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
}

/// The token of `request`: the bearer header, or the query parameter on a WebSocket upgrade.
fn token_of(request: &Request) -> Result<&str, TokenError> {
    let header = request.bearer_token();
    let query = if is_websocket_upgrade(request) {
        query_token(request.query.as_deref())?
    } else {
        None
    };
    match (header, query) {
        (Some(_), Some(_)) => Err(TokenError::Malformed("two tokens")),
        (Some(t), None) | (None, Some(t)) => Ok(t),
        (None, None) => Err(TokenError::Missing),
    }
}

/// The single `access_token` value of `query`. Tokens are base64url and dots, so the value
/// needs no percent-decoding; a value with `%` or given twice is refused.
fn query_token(query: Option<&str>) -> Result<Option<&str>, TokenError> {
    let mut found = None;
    for pair in query.unwrap_or("").split('&') {
        let Some(value) = pair
            .strip_prefix(QUERY_PARAM)
            .and_then(|rest| rest.strip_prefix('='))
        else {
            continue;
        };
        if found.is_some() {
            return Err(TokenError::Malformed("two tokens"));
        }
        if value.is_empty() || value.contains('%') {
            return Err(TokenError::Malformed("query token"));
        }
        found = Some(value);
    }
    Ok(found)
}
