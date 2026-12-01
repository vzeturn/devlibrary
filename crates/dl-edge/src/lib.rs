#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
// Sockets, threads and a clock: nothing here exists in the browser, so the crate is empty
// there (it still builds for `wasm32-unknown-unknown`, as every crate must).
#![cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]

mod config;
mod conn;
mod error;
mod handler;
mod limiter;
mod policy;
mod request;
mod response;
mod server;
mod stream;
pub mod token;

pub use config::{EdgeConfig, RateLimit};
pub use dl_http::{Headers, Method, StatusCode};
pub use error::Error;
pub use handler::{Authenticator, Denial, DenyAll, Event, Handler, Principal, WsHandler};
pub use request::Request;
pub use response::Response;
pub use server::{EdgeServer, RunningServer, ShutdownHandle};
pub use stream::EdgeStream;
pub use token::{OfflineTokenAuth, SiteKeys, TokenClaims, TokenError, mint};
