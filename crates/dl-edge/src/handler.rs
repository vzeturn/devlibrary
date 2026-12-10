//! The plug-in points of the edge: routing, authentication, WebSocket sessions, events.

use std::net::SocketAddr;

use dl_http::StatusCode;
use dl_ws::WebSocket;

use crate::{EdgeStream, Request, Response};

/// Serves every request that is not one of the built-in routes (`/edge/v1/health`,
/// `/edge/v1/ws`). Any `Fn(&Request) -> Response` is a handler.
///
/// The handler runs on the connection's thread. A panic is caught and answered with 500
/// (and the connection is closed), so a bug in one route never takes the server down.
///
/// # Authentication must be a bearer token
/// A cross-origin request that the browser does not preflight (a simple `GET` or `POST` with
/// a form content type) still reaches the handler: CORS only hides the answer from the page,
/// it does not stop the request. A handler must therefore authenticate with a bearer token in
/// the `Authorization` header, never with a cookie or other ambient credential, or any web
/// page open on the LAN could act as the user. `Access-Control-*` headers a handler sets are
/// dropped by the server.
pub trait Handler: Send + Sync + 'static {
    /// Answers one request.
    fn handle(&self, request: &Request) -> Response;
}

impl<F> Handler for F
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    fn handle(&self, request: &Request) -> Response {
        self(request)
    }
}

/// The handler used when none is set: 404 for everything.
pub(crate) struct NotFound;

impl Handler for NotFound {
    fn handle(&self, _request: &Request) -> Response {
        Response::error(404, "not_found")
    }
}

/// Who a request was authenticated as.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Principal {
    /// A stable identifier of the caller (user or device); never a secret.
    pub subject: String,
    /// The tenant, when the credential names one (an offline edge token always does).
    pub tenant: Option<String>,
    /// The site, when the credential names one.
    pub site: Option<String>,
    /// Scopes and roles granted by the credential; empty when it carries none.
    pub scopes: Vec<String>,
    /// When the credential expires (Unix seconds), if it does. A long WebSocket session can
    /// end itself at this instant.
    pub expires_at: Option<u64>,
}

impl Principal {
    /// A principal with `subject` and nothing else.
    pub fn new(subject: impl Into<String>) -> Principal {
        Principal {
            subject: subject.into(),
            tenant: None,
            site: None,
            scopes: Vec::new(),
            expires_at: None,
        }
    }

    /// Whether `scope` was granted (exact match).
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// Why an [`Authenticator`] refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// No valid credentials: answered 401.
    Unauthorized,
    /// Valid credentials without the right to do this: answered 403.
    Forbidden,
}

/// Decides whether a request may open a WebSocket. [`OfflineTokenAuth`](crate::OfflineTokenAuth)
/// (slice 15 of ADR 0011) verifies signed edge tokens offline; the default ([`DenyAll`])
/// refuses everything with 401. A panic in an
/// authenticator is caught and answered 500.
///
/// Like a [`Handler`], it must rely on a token the page sets itself, never on cookies: the
/// browser applies no CORS to a WebSocket upgrade.
///
/// Browsers cannot set `Authorization` on a WebSocket, so an implementation reads the token
/// from wherever the app puts it (query string, subprotocol header); the whole [`Request`] is
/// passed. Any `Fn(&Request) -> Result<Principal, Denial>` is an authenticator.
pub trait Authenticator: Send + Sync + 'static {
    /// Verifies `request`.
    ///
    /// # Errors
    /// A [`Denial`] that decides between 401 and 403.
    fn authenticate(&self, request: &Request) -> Result<Principal, Denial>;
}

impl<F> Authenticator for F
where
    F: Fn(&Request) -> Result<Principal, Denial> + Send + Sync + 'static,
{
    fn authenticate(&self, request: &Request) -> Result<Principal, Denial> {
        self(request)
    }
}

/// The default authenticator: denies every request.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

impl Authenticator for DenyAll {
    fn authenticate(&self, _request: &Request) -> Result<Principal, Denial> {
        Err(Denial::Unauthorized)
    }
}

/// Runs a WebSocket session after the upgrade handshake. It owns the connection's thread
/// until it returns; the server closes the socket afterwards.
///
/// The stream already has `ws_read_timeout` set, so a loop on [`WebSocket::read`] wakes
/// regularly (`Error::is_timeout`) to send pings or queued messages. Any
/// `Fn(Principal, WebSocket<EdgeStream>)` is a handler. A panic is caught and ends the
/// connection.
pub trait WsHandler: Send + Sync + 'static {
    /// Serves one session for the authenticated `principal`.
    fn handle(&self, principal: Principal, socket: WebSocket<EdgeStream>);
}

impl<F> WsHandler for F
where
    F: Fn(Principal, WebSocket<EdgeStream>) + Send + Sync + 'static,
{
    fn handle(&self, principal: Principal, socket: WebSocket<EdgeStream>) {
        self(principal, socket);
    }
}

/// Something noteworthy that the server handled without failing the caller. Events carry no
/// request bodies and no tokens, so they are safe to log.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// A connection was closed unanswered because `max_connections` were already open.
    Refused {
        /// The client.
        peer: SocketAddr,
    },
    /// The TLS handshake failed (scanners and old clients do this all the time).
    HandshakeFailed {
        /// The client.
        peer: SocketAddr,
        /// The TLS error text.
        error: String,
    },
    /// A request was refused by the server itself: parse limits, Host, rate limit, CORS.
    Rejected {
        /// The client.
        peer: SocketAddr,
        /// The status sent.
        status: StatusCode,
        /// The short code in the response body.
        reason: &'static str,
    },
    /// A handler panicked; the client got 500.
    HandlerPanic {
        /// The client.
        peer: SocketAddr,
    },
    /// Reading or writing a connection failed (not a timeout of an idle keep-alive).
    ConnectionError {
        /// The client.
        peer: SocketAddr,
        /// The I/O error text.
        error: String,
    },
}
