//! The socket under the dl-rt/1 session (RT-1318 S5): `GET /sync/v1/session` upgraded
//! with the same signed headers as the command socket (`/sync/v1/commands/ws`) over the
//! same `dl-ws` client. Each WebSocket binary message carries one dl-rt/1 frame.

use std::fmt;
use std::time::Duration;

use dl_ws::{CloseFrame, Message, WebSocket};

use super::SESSION_PATH;
use crate::transport::signer::{NONCE_HEADER, SIGNATURE_HEADER, TIMESTAMP_HEADER};
use crate::transport::{self, SyncHttpClient, TokenProvider};
use crate::util::ctx::Ctx;

/// How long the upgrade may take; the uploader thread waits for it, so it is short.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a write may block before the link counts as dead.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Shortest read wait (a zero socket timeout is an OS error).
const MIN_WAIT: Duration = Duration::from_millis(1);

/// Why the link could not be opened or used.
#[derive(Debug)]
pub enum LinkError {
    /// The cloud answered the upgrade with this status (404 before the cloud has the
    /// route, 401 with a stale token, 403 ...).
    Refused {
        /// HTTP status.
        status: u16,
    },
    /// No token or signature (the cloud call that fetches them failed).
    Transport(transport::Error),
    /// The socket failed.
    Ws(dl_ws::Error),
    /// The cloud closed the socket.
    Closed,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::Refused { status } => {
                write!(f, "session upgrade refused with HTTP {status}")
            }
            LinkError::Transport(e) => write!(f, "{e}"),
            LinkError::Ws(e) => write!(f, "{e}"),
            LinkError::Closed => f.write_str("the cloud closed the session socket"),
        }
    }
}

impl std::error::Error for LinkError {}

impl From<transport::Error> for LinkError {
    fn from(e: transport::Error) -> LinkError {
        LinkError::Transport(e)
    }
}

impl From<dl_ws::Error> for LinkError {
    fn from(e: dl_ws::Error) -> LinkError {
        match e {
            dl_ws::Error::Rejected { status, .. } => LinkError::Refused { status },
            dl_ws::Error::Closed => LinkError::Closed,
            other => LinkError::Ws(other),
        }
    }
}

/// One open session socket.
pub struct WsLink {
    ws: WebSocket<dl_http::Upgraded>,
}

impl fmt::Debug for WsLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsLink").finish_non_exhaustive()
    }
}

impl WsLink {
    /// Opens the socket at `url` with the bearer token and the signed headers of
    /// `GET /sync/v1/session`. A 401 drops the cached token so the next attempt fetches
    /// a new one (as the command socket does). `caps` is the `MM-Session-Caps` list
    /// to advertise (RT-1318 S7); `None` sends no such header.
    pub fn open(
        http: &SyncHttpClient,
        tokens: &TokenProvider,
        url: &str,
        caps: Option<&str>,
        ctx: &Ctx,
    ) -> Result<WsLink, LinkError> {
        if ctx.is_done() {
            return Err(LinkError::Transport(transport::Error::Cancelled));
        }
        let bearer = tokens.get_access_token(ctx)?;
        let h = http.sign_only("GET", SESSION_PATH)?;
        let mut headers = vec![
            ("Authorization".into(), format!("Bearer {bearer}")),
            (TIMESTAMP_HEADER.into(), h.timestamp),
            (NONCE_HEADER.into(), h.nonce),
            (SIGNATURE_HEADER.into(), h.signature),
        ];
        if let Some(caps) = caps {
            headers.push((super::commands::CAPS_HEADER.into(), caps.to_owned()));
        }
        let options = dl_ws::ConnectOptions {
            headers,
            timeout: Some(CONNECT_TIMEOUT),
            ..Default::default()
        };
        let client =
            dl_http::Client::with_options(crate::transport::http::client_options(CONNECT_TIMEOUT));
        let ws = match dl_ws::connect_with(&client, url, &options) {
            Ok((ws, _resp)) => ws,
            Err(e) => {
                let e = LinkError::from(e);
                if matches!(e, LinkError::Refused { status: 401 }) {
                    tokens.invalidate();
                }
                return Err(e);
            }
        };
        ws.set_write_timeout(Some(WRITE_TIMEOUT))?;
        Ok(WsLink { ws })
    }

    /// Writes one encoded frame.
    pub fn send(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        Ok(self.ws.send_binary(frame)?)
    }

    /// The next frame read within `wait`, `None` when none came (or only a WebSocket
    /// ping or pong, which `dl-ws` answers itself).
    pub fn recv(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, LinkError> {
        self.ws.set_read_timeout(Some(wait.max(MIN_WAIT)))?;
        match self.ws.read() {
            Ok(Message::Binary(b)) => Ok(Some(b)),
            Ok(Message::Ping(_) | Message::Pong(_)) => Ok(None),
            Ok(Message::Text(_)) => Err(LinkError::Ws(dl_ws::Error::Protocol(
                "text message on the dl-rt/1 session",
            ))),
            Ok(Message::Close(_)) => Err(LinkError::Closed),
            Err(e) if e.is_timeout() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Ends the socket with a normal WebSocket close.
    pub fn close(mut self) -> Result<(), LinkError> {
        Ok(self.ws.close(Some(CloseFrame::normal()))?)
    }
}
