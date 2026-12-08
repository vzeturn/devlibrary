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

/// Index of the step that last connected ([`connect`]): kept for the life of the process,
/// like the agent's `sql` module keeps its transport.
static SETTLED_STEP: AtomicUsize = AtomicUsize::new(0);

/// One way [`connect`] reaches the server: the `sql` module's rungs
/// (`dl_agent::sql::transport`, PROTOCOL.md §9.4) for a configuration that demands
/// encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The configuration as written (whole session encrypted, TLS 1.2 minimum).
    AsConfigured,
    /// TLS 1.0 allowed, the whole session still encrypted.
    Tls10,
    /// TLS 1.0 allowed and only the LOGIN7 packet encrypted (`Encrypt::Off`): the rung the
    /// `sql` module connects on against SQL Server 2008 R2 RTM, which completes a TLS 1.0
    /// handshake and then resets a fully encrypted session (RT-2428). The credentials
    /// still cross inside TLS.
    Tls10LoginOnly,
}

impl Step {
    /// `base` adjusted for this step.
    fn apply(self, base: &dl_tds::Config) -> dl_tds::Config {
        match self {
            Step::AsConfigured => Rung::AsConfigured.apply(base),
            Step::Tls10 => Rung::Tls10.apply(base),
            Step::Tls10LoginOnly => Rung::Tls10.apply(base).with_encrypt(dl_tds::Encrypt::Off),
        }
    }
}

/// Opens `cfg` with the agent `sql` module's transport ladder (`dl_agent::sql::transport`,
/// PROTOCOL.md §9.4): as configured, then with TLS 1.0 allowed when the server cannot finish
/// the TLS 1.2 handshake or drops the connection (SQL Server 2008 R2 / 2012 without the TLS
/// 1.2 update), then, only where the `sql` module may go below full encryption (a Windows
/// login or a server on this computer, [`transport::clear_allowed`]), TLS 1.0 with the
/// login encrypted and the session not, as the `sql` module's `tls1.0` rung does. This
/// ladder has no clear-text rung: the credentials always cross inside TLS. A refused or
/// timed-out dial, a certificate error or an answer from SQL Server itself never steps down,
/// so a server that finishes the TLS 1.2 handshake keeps the configured encryption.
///
/// # Errors
/// The `dl_tds` error of the last step tried.
pub fn connect(cfg: &dl_tds::Config) -> Result<dl_tds::Client, dl_tds::Error> {
    let here = std::env::var("COMPUTERNAME").ok();
    connect_with(cfg, here.as_deref(), &SETTLED_STEP, dl_tds::Client::connect)
}

/// The steps [`connect`] tries for `cfg` (`this_computer`: the NetBIOS name). TLS 1.0 is
/// added unless encryption is off or the minimum already allows it; the login-only step only
/// for a configuration that demands whole-session encryption and may go below it.
fn steps(cfg: &dl_tds::Config, this_computer: Option<&str>) -> Vec<Step> {
    let mut out = vec![Step::AsConfigured];
    if cfg.encrypt() == dl_tds::Encrypt::Disabled {
        return out;
    }
    if cfg.tls_min() > dl_tds::TlsVersion::Tls10 {
        out.push(Step::Tls10);
    }
    if cfg.encrypt() == dl_tds::Encrypt::Required && transport::clear_allowed(cfg, this_computer) {
        out.push(Step::Tls10LoginOnly);
    }
    out
}

/// [`connect`] with this computer's name, the remembered step and the dial given (tests).
fn connect_with<T>(
    cfg: &dl_tds::Config,
    this_computer: Option<&str>,
    settled: &AtomicUsize,
    mut open: impl FnMut(&dl_tds::Config) -> Result<T, dl_tds::Error>,
) -> Result<T, dl_tds::Error> {
    let steps = steps(cfg, this_computer);
    let mut i = settled.load(Ordering::Relaxed).min(steps.len() - 1);
    loop {
        match open(&steps[i].apply(cfg)) {
            Err(e) if i + 1 < steps.len() && transport::should_step_down(&e) => i += 1,
            Ok(c) => {
                settled.store(i, Ordering::Relaxed);
                return Ok(c);
            }
            Err(e) => return Err(e),
        }
    }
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
        let out = connect_with(&cfg, None, &settled, |c| {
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
        connect_with(&cfg, None, &settled, |c| {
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
            let out: Result<(), _> = connect_with(&cfg, None, &AtomicUsize::new(0), |_| {
                tries += 1;
                Err(dl_tds::Error::Io(std::io::Error::new(e, "x")))
            });
            assert!(out.is_err());
            assert_eq!(tries, 1, "{e:?}");
        }
        // Every step dropped: three tries, the last error comes back, never clear text.
        let mut seen = Vec::new();
        let out: Result<(), _> = connect_with(&cfg, None, &AtomicUsize::new(0), |c| {
            seen.push(c.encrypt());
            Err(reset())
        });
        assert!(matches!(out, Err(dl_tds::Error::Io(_))));
        assert_eq!(
            seen,
            [
                dl_tds::Encrypt::Required,
                dl_tds::Encrypt::Required,
                dl_tds::Encrypt::Off
            ]
        );
        assert!(!seen.contains(&dl_tds::Encrypt::Disabled));
    }

    /// KALAM-SMILE (RT-2428): SQL Server 2008 R2 RTM resets TLS 1.2 and a fully encrypted
    /// TLS 1.0 session; the agent's `sql` module connects with TLS 1.0 and the login
    /// encrypted. The Windows-login setup connection to `.` and to `localhost,1433` gets
    /// there too, and stays there for the process.
    #[test]
    fn a_windows_login_to_this_computer_ends_on_tls10_login_only_like_the_sql_module() {
        for instance in [".", "localhost,1433", "(local)"] {
            let cfg = data_source(instance)
                .with_encrypt(dl_tds::Encrypt::Required)
                .with_integrated_auth();
            assert_eq!(cfg.host(), "localhost", "{instance}");
            let settled = AtomicUsize::new(0);
            let mut seen = Vec::new();
            let out = connect_with(&cfg, Some("KALAM-SMILE"), &settled, |c| {
                seen.push((c.tls_min(), c.encrypt()));
                if c.encrypt() == dl_tds::Encrypt::Off {
                    Ok(())
                } else {
                    Err(reset())
                }
            });
            assert!(out.is_ok(), "{instance}");
            assert_eq!(
                seen,
                [
                    (cfg.tls_min(), dl_tds::Encrypt::Required),
                    (dl_tds::TlsVersion::Tls10, dl_tds::Encrypt::Required),
                    (dl_tds::TlsVersion::Tls10, dl_tds::Encrypt::Off),
                ],
                "{instance}"
            );
            assert_eq!(settled.load(Ordering::Relaxed), 2, "{instance}");
        }
    }

    /// A server that finishes the TLS 1.2 handshake keeps whole-session encryption: no step
    /// down without a handshake failure or a dropped connection.
    #[test]
    fn a_tls12_server_keeps_the_configured_encryption() {
        let cfg = data_source(".")
            .with_encrypt(dl_tds::Encrypt::Required)
            .with_integrated_auth();
        let mut seen = Vec::new();
        connect_with(&cfg, None, &AtomicUsize::new(0), |c| {
            seen.push((c.tls_min(), c.encrypt()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [(cfg.tls_min(), dl_tds::Encrypt::Required)]);
        assert!(cfg.tls_min() > dl_tds::TlsVersion::Tls10);
    }

    /// A SQL login to another computer stops at TLS 1.0 with the whole session encrypted,
    /// as the `sql` module's ladder does for it.
    #[test]
    fn a_sql_login_to_another_computer_never_goes_below_full_encryption() {
        let cfg = agent_connection(r"FO-SERVER\SQLEXPRESS", "SMILE_FO", "pw");
        assert_eq!(
            steps(&cfg, Some("POS-01")),
            [Step::AsConfigured, Step::Tls10]
        );
        let mut seen = Vec::new();
        let out: Result<(), _> = connect_with(&cfg, Some("POS-01"), &AtomicUsize::new(2), |c| {
            seen.push(c.encrypt());
            Err(reset())
        });
        assert!(out.is_err());
        // A step settled by another (local) connection is clamped, never weakens this one.
        assert_eq!(seen, [dl_tds::Encrypt::Required]);
        // The same login to this computer by its NetBIOS name may use the login-only step.
        let here = agent_connection("POS-01", "SMILE_FO", "pw");
        assert_eq!(
            steps(&here, Some("pos-01")),
            [Step::AsConfigured, Step::Tls10, Step::Tls10LoginOnly]
        );
    }

    #[test]
    fn the_tls10_steps_are_left_out_when_they_cannot_help() {
        let cfg = agent_connection("localhost", "SMILE_POS", "pw");
        assert_eq!(
            steps(&cfg, None),
            [Step::AsConfigured, Step::Tls10, Step::Tls10LoginOnly]
        );
        let low = cfg.clone().with_tls_min(dl_tds::TlsVersion::Tls10);
        assert_eq!(
            steps(&low, None),
            [Step::AsConfigured, Step::Tls10LoginOnly]
        );
        let login_only = cfg.clone().with_encrypt(dl_tds::Encrypt::Off);
        assert_eq!(steps(&login_only, None), [Step::AsConfigured, Step::Tls10]);
        let clear = cfg.with_encrypt(dl_tds::Encrypt::Disabled);
        assert_eq!(steps(&clear, None), [Step::AsConfigured]);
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
