//! The runtime SQL Server connection of the least-privilege `pda_sync` login (port of
//! `Bootstrap/AgentSqlConnection.cs`), as a `dl_tds::Config` with the settings the C#
//! `SqlConnectionStringBuilder` produces with Microsoft.Data.SqlClient 5.2:
//!
//! | SqlClient | dl-tds |
//! |---|---|
//! | `Encrypt` (default `Mandatory` since SqlClient 4.0) | [`Encrypt::Required`](dl_tds::Encrypt::Required) |
//! | `TrustServerCertificate=true` | `with_trust_server_certificate(true)` |
//! | `ConnectTimeout=10` | `with_connect_timeout(10 s)` |
//! | `ApplicationIntent=ReadWrite` | the default (no read-only intent) |
//! | `ApplicationName=PdaSyncAgent` | `with_app_name("PdaSyncAgent")` |
//! | `DataSource` `host\instance,port`, `tcp:` prefix, `.` / `(local)` | [`data_source`] |
//!
//! SqlClient's command timeout (30 s per command) is the caller's business
//! (`dl_tds::Client::set_timeout`), as is SqlClient's login-phase timeout, which dl-tds
//! bounds per connect attempt.

use super::errors::{AgentError, codes};
use super::identity::AgentIdentity;
use crate::security::{SecretStore, names};
use dl_agent::sql::transport::{self, Rung};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// `ApplicationName` of the runtime connection.
pub const APP_NAME: &str = "PdaSyncAgent";
/// The runtime SQL login.
pub const LOGIN: &str = "pda_sync";
/// `ConnectTimeout` of the runtime connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A SqlClient `Data Source` (`host`, `host\instance`, `host,port`, `tcp:host\instance,port`,
/// `.`, `(local)`) applied to a fresh `dl_tds::Config`.
pub fn data_source(instance: &str) -> dl_tds::Config {
    let mut s = instance.trim();
    for prefix in ["tcp:", "TCP:", "Tcp:"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
        }
    }
    let (server, port) = match s.rsplit_once(',') {
        Some((h, p)) => (h.trim(), p.trim().parse::<u16>().ok()),
        None => (s, None),
    };
    let (host, inst) = match server.split_once('\\') {
        Some((h, i)) => (h.trim(), Some(i.trim())),
        None => (server, None),
    };
    let host = if host.is_empty() || host == "." || host.eq_ignore_ascii_case("(local)") {
        "localhost"
    } else {
        host
    };
    let mut c = dl_tds::Config::new(host);
    if let Some(i) = inst {
        c = c.with_instance(i);
    }
    if let Some(p) = port {
        c = c.with_port(p);
    }
    c
}

/// The connection of `pda_sync` to `database` on `instance` (the enroll preflight uses it
/// before an identity exists). The password is registered with the secret scrubber.
pub fn agent_connection(instance: &str, database: &str, password: &str) -> dl_tds::Config {
    crate::reporting::scrubber::register(Some(password));
    data_source(instance)
        .with_database(database)
        .credentials(LOGIN, password)
        .with_encrypt(dl_tds::Encrypt::Required)
        .with_trust_server_certificate(true)
        .with_connect_timeout(CONNECT_TIMEOUT)
        .with_app_name(APP_NAME)
}

/// The runtime connection of an enrolled agent: its SQL target and the stored `pda_sync`
/// password.
pub fn agent_connection_for(
    identity: &AgentIdentity,
    secrets: &dyn SecretStore,
) -> Result<dl_tds::Config, AgentError> {
    let (Some(instance), Some(database)) = (&identity.sql_instance, &identity.sql_database) else {
        return Err(AgentError::new(
            codes::NOT_ENROLLED,
            "Agent has no SQL target recorded; re-run enroll.",
        ));
    };
    let password = secrets
        .load(names::SQL_PASSWORD)
        .map_err(|e| AgentError::with_source(codes::KEY_STORE_FAILED, e.to_string(), e))?
        .ok_or_else(|| {
            AgentError::new(
                codes::REENROLL_REQUIRED,
                "The pda_sync password is missing; re-run enroll.",
            )
        })?;
    Ok(agent_connection(
        instance,
        database,
        &String::from_utf8_lossy(&password),
    ))
}

/// Index of the rung that last connected ([`connect`]): kept for the life of the process,
/// like the agent's `sql` module keeps its transport.
static SETTLED_RUNG: AtomicUsize = AtomicUsize::new(0);

/// Opens `cfg` with the agent `sql` module's transport ladder (`dl_agent::sql::transport`,
/// PROTOCOL.md §9.4): as configured, then with TLS 1.0 allowed when the server cannot finish
/// the TLS 1.2 handshake or drops the connection (SQL Server 2008 R2 / 2012 without the TLS
/// 1.2 update). Encryption stays as configured on both rungs (required for the setup and
/// `pda_sync` logins): this ladder has no unencrypted rung. A refused or timed-out dial, a
/// certificate error or an answer from SQL Server itself never steps down.
///
/// # Errors
/// The `dl_tds` error of the last rung tried.
pub fn connect(cfg: &dl_tds::Config) -> Result<dl_tds::Client, dl_tds::Error> {
    connect_with(cfg, &SETTLED_RUNG, dl_tds::Client::connect)
}

/// The rungs [`connect`] tries for `cfg`: TLS 1.0 is added unless encryption is off or the
/// minimum already allows it.
fn encrypted_rungs(cfg: &dl_tds::Config) -> Vec<Rung> {
    let mut out = vec![Rung::AsConfigured];
    if cfg.encrypt() != dl_tds::Encrypt::Disabled && cfg.tls_min() > dl_tds::TlsVersion::Tls10 {
        out.push(Rung::Tls10);
    }
    out
}

/// [`connect`] with the remembered rung and the dial given (tests).
fn connect_with<T>(
    cfg: &dl_tds::Config,
    settled: &AtomicUsize,
    mut open: impl FnMut(&dl_tds::Config) -> Result<T, dl_tds::Error>,
) -> Result<T, dl_tds::Error> {
    let rungs = encrypted_rungs(cfg);
    let start = settled.load(Ordering::Relaxed);
    let (out, at) = transport::walk(&rungs, start, |rung| open(&rung.apply(cfg)));
    if out.is_ok() {
        settled.store(at, Ordering::Relaxed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SQL Server 2008 R2 RTM after a TLS 1.2 ClientHello: the connection is reset.
    fn reset() -> dl_tds::Error {
        dl_tds::Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "the server reset the TLS 1.2 handshake",
        ))
    }

    #[test]
    fn a_failed_tls12_handshake_retries_with_tls10_still_encrypted() {
        let cfg = agent_connection("localhost,1433", "SMILE_POS", "pw-1234-secret");
        let settled = AtomicUsize::new(0);
        let mut seen = Vec::new();
        let out = connect_with(&cfg, &settled, |c| {
            seen.push((c.tls_min(), c.encrypt()));
            if c.tls_min() > dl_tds::TlsVersion::Tls10 {
                Err(reset())
            } else {
                Ok(())
            }
        });
        assert!(out.is_ok());
        assert_eq!(
            seen,
            [
                (cfg.tls_min(), dl_tds::Encrypt::Required),
                (dl_tds::TlsVersion::Tls10, dl_tds::Encrypt::Required),
            ]
        );
        // Settled: the next connection starts on TLS 1.0, like the sql module's connector.
        seen.clear();
        connect_with(&cfg, &settled, |c| {
            seen.push((c.tls_min(), c.encrypt()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            seen,
            [(dl_tds::TlsVersion::Tls10, dl_tds::Encrypt::Required)]
        );
    }

    #[test]
    fn only_a_handshake_or_a_dropped_connection_steps_down() {
        let cfg = agent_connection("localhost,1433", "SMILE_POS", "pw");
        for e in [
            std::io::ErrorKind::ConnectionRefused,
            std::io::ErrorKind::TimedOut,
        ] {
            let mut tries = 0;
            let out: Result<(), _> = connect_with(&cfg, &AtomicUsize::new(0), |_| {
                tries += 1;
                Err(dl_tds::Error::Io(std::io::Error::new(e, "x")))
            });
            assert!(out.is_err());
            assert_eq!(tries, 1, "{e:?}");
        }
        // Both rungs dropped: two tries, the last error comes back, never clear text.
        let mut seen = Vec::new();
        let out: Result<(), _> = connect_with(&cfg, &AtomicUsize::new(0), |c| {
            seen.push(c.encrypt());
            Err(reset())
        });
        assert!(matches!(out, Err(dl_tds::Error::Io(_))));
        assert_eq!(seen, [dl_tds::Encrypt::Required, dl_tds::Encrypt::Required]);
    }

    #[test]
    fn the_tls10_rung_is_left_out_when_it_cannot_help() {
        let cfg = agent_connection("localhost", "SMILE_POS", "pw");
        assert_eq!(encrypted_rungs(&cfg), [Rung::AsConfigured, Rung::Tls10]);
        let low = cfg.clone().with_tls_min(dl_tds::TlsVersion::Tls10);
        assert_eq!(encrypted_rungs(&low), [Rung::AsConfigured]);
        let clear = cfg.with_encrypt(dl_tds::Encrypt::Disabled);
        assert_eq!(encrypted_rungs(&clear), [Rung::AsConfigured]);
    }

    #[test]
    fn data_sources_parse_like_sqlclient() {
        let c = data_source(r".\SQLEXPRESS");
        assert_eq!(
            (c.host(), c.instance(), c.port()),
            ("localhost", Some("SQLEXPRESS"), None)
        );
        let c = data_source(r"tcp:SQLBOX\POS,1444");
        assert_eq!(
            (c.host(), c.instance(), c.port()),
            ("SQLBOX", Some("POS"), Some(1444))
        );
        let c = data_source("(local)");
        assert_eq!((c.host(), c.instance()), ("localhost", None));
        let c = data_source("10.0.0.5,14333");
        assert_eq!((c.host(), c.port()), ("10.0.0.5", Some(14333)));
    }

    #[test]
    fn the_runtime_connection_matches_the_csharp_builder() {
        let c = agent_connection(r"SQLBOX\POS", "SMILE_POS", "pw-1234-secret");
        assert_eq!(c.user(), "pda_sync");
        assert_eq!(c.password(), "pw-1234-secret");
        assert_eq!(c.database(), "SMILE_POS");
        assert_eq!(c.app_name(), "PdaSyncAgent");
        assert_eq!(c.encrypt(), dl_tds::Encrypt::Required);
        assert!(c.trust_server_certificate());
        assert!(!c.read_only_intent());
        assert_eq!(c.connect_timeout(), Duration::from_secs(10));
        assert_eq!(crate::reporting::scrub("x pw-1234-secret y"), "x *** y");
    }
}
