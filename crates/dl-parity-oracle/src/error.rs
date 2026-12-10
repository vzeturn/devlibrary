//! The one error type of the oracle (every error is exit code 2).

use std::fmt;

/// A failed snapshot, load, rule parse or diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    /// An error with `msg`.
    pub fn new(msg: impl Into<String>) -> Error {
        Error(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error(format!("io: {e}"))
    }
}

impl From<dl_tds::Error> for Error {
    fn from(e: dl_tds::Error) -> Error {
        Error(format!("sql: {e}"))
    }
}

impl From<dl_json::Error> for Error {
    fn from(e: dl_json::Error) -> Error {
        Error(format!("json: {e}"))
    }
}
