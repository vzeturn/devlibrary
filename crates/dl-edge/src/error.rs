use std::fmt;
use std::io;

/// Errors returned by this crate.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The [`EdgeConfig`](crate::EdgeConfig) is not usable; the text says which part.
    Config(&'static str),
    /// A socket operation failed (bind, accept, read, write).
    Io(io::Error),
    /// The TLS layer failed (server credential, handshake).
    Tls(dl_tls::Error),
    /// The peer sent a request the server refuses. `status` is the HTTP status the peer is
    /// answered with and `reason` a short stable code (also the `error` field of the JSON
    /// body). This is what the request parser returns for malformed or oversized input.
    Request {
        /// The HTTP status code sent back (400, 413, 414, 417, 431, 501, 505, ...).
        status: u16,
        /// A short lower-case code such as `bad_request_line` or `body_too_large`.
        reason: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(why) => write!(f, "invalid edge configuration: {why}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Tls(e) => write!(f, "TLS error: {e}"),
            Error::Request { status, reason } => {
                write!(f, "request refused with {status}: {reason}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Tls(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<dl_tls::Error> for Error {
    fn from(e: dl_tls::Error) -> Error {
        Error::Tls(e)
    }
}

/// Shorthand used by the parser.
pub(crate) fn refuse(status: u16, reason: &'static str) -> Error {
    Error::Request { status, reason }
}
