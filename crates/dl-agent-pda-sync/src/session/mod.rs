//! The dl-rt/1 session to the cloud (RT-1318 S5, ADR 0011 D3, `docs/protocol/dl-rt-1.md`):
//! one long-lived WebSocket to `GET /sync/v1/session` that carries capture batches as data
//! frames instead of one `POST /sync/v1/batches` each. Off unless `Agent:Session:Enabled`;
//! the uploader posts whenever the session is off, down or refused. With
//! `Agent:Session:Commands` it also takes commands on chan 2 and answers on chan 3
//! (RT-1318 S7, [`commands`]).

pub mod client;
pub mod commands;
pub mod link;

use std::sync::Arc;
use std::time::Duration;

use dl_agent_rt::{Config, DEFAULT_MAX_FRAME, HEADER_LEN, Limits};

pub use client::{Down, Refusal, SESSION_CATEGORY, Sent, SessionClient, Settings};
pub use commands::{CAPS_COMMANDS, CAPS_HEADER, CommandSlot, command_slot};
pub use link::{LinkError, WsLink};

use crate::config::SessionOptions;
use crate::reporting::Logger;
use crate::transport::{RetryPolicy, SyncHttpClient, TokenProvider};

/// The session route.
pub const SESSION_PATH: &str = "/sync/v1/session";

/// `ws(s)://<authority of base>/sync/v1/session`.
pub fn session_url(base: &str) -> String {
    crate::commands::channel::ws_url(base, SESSION_PATH)
}

/// The client settings of `options` for the cloud at `base`; out-of-range values fall back
/// to the defaults (a frame must hold at least its header and some payload).
pub fn settings_for(options: &SessionOptions, base: &str) -> Settings {
    let defaults = SessionOptions::default();
    let max_frame = usize::try_from(options.max_frame_bytes)
        .ok()
        .filter(|&m| m > HEADER_LEN + 64)
        .unwrap_or(DEFAULT_MAX_FRAME);
    let limits = Limits::new(max_frame);
    let credit = u64::try_from(options.initial_credit_bytes)
        .ok()
        .filter(|&c| c > 0)
        .unwrap_or(limits.max_payload() as u64);
    let ack = u64::try_from(options.ack_timeout_seconds)
        .ok()
        .filter(|&s| s > 0)
        .unwrap_or(u64::try_from(defaults.ack_timeout_seconds).unwrap_or(5));
    Settings {
        url: session_url(base),
        ack_timeout: Duration::from_secs(ack),
        config: Config {
            limits,
            initial_credit: [credit; 5],
        },
    }
}

/// The session client when `options.enabled`, else `None` (the uploader then only posts);
/// with `options.commands` it takes commands from the channel the command service puts in
/// `commands`.
pub fn client_for(
    options: &SessionOptions,
    http: &Arc<SyncHttpClient>,
    tokens: &Arc<TokenProvider>,
    retry: &RetryPolicy,
    log: &Logger,
    commands: &CommandSlot,
) -> Option<SessionClient> {
    options.enabled.then(|| {
        let settings = settings_for(options, &http.base_url().to_string());
        let client = SessionClient::new(settings, http.clone(), tokens.clone(), retry.clone(), log);
        if options.commands {
            client.with_commands(commands.clone())
        } else {
            client
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_maps_scheme_and_keeps_authority() {
        assert_eq!(
            session_url("https://cloud.example:8443/base/?x=1"),
            "wss://cloud.example:8443/sync/v1/session"
        );
        assert_eq!(
            session_url("http://127.0.0.1:9/"),
            "ws://127.0.0.1:9/sync/v1/session"
        );
    }

    #[test]
    fn settings_use_defaults_for_bad_values() {
        let s = settings_for(&SessionOptions::default(), "https://c/");
        assert_eq!(s.ack_timeout, Duration::from_secs(5));
        assert_eq!(s.config.limits.max_frame(), 1 << 20);
        assert_eq!(s.config.initial_credit, [1_048_552; 5]);
        let bad = SessionOptions {
            enabled: true,
            ack_timeout_seconds: 0,
            initial_credit_bytes: -1,
            max_frame_bytes: 10,
            commands: false,
        };
        let s = settings_for(&bad, "https://c/");
        assert_eq!(s.ack_timeout, Duration::from_secs(5));
        assert_eq!(s.config.limits.max_frame(), 1 << 20);
        assert_eq!(s.config.initial_credit, [(1 << 20) - 24; 5]);
    }
}
