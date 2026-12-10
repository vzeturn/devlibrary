//! [`TdsSmile`]: one lazily opened SMILE connection (reopened after a broken session), the
//! .NET connection-string defaults (`SmileConnectionFactory`), the identity probe
//! (`SmileDbIdentityProbe`) and the health ping.
//!
//! The module opens two of these, one for the sync thread (ping, identity) and one for the
//! scan thread, so a slow scan never delays a heartbeat. The scan and checkout connections
//! are opened with [`TdsSmile::for_background_reads`] (RT-0756): every session they open gets
//! `SET LOCK_TIMEOUT 2000` first, so a scan never queues behind (or ahead of) the front desk.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use dl_agent_ops::exec::tx::TxKind;
use dl_tds::{Client, Config, Encrypt, Param, ResultSet, Row, TlsVersion};

use super::{BACKGROUND_LOCK_TIMEOUT_MS, SmileError, SmileHealth, rows};
use crate::identity::{ForeignState, IdentityProbe, Snapshot};
use crate::sqlreg::path::{Opts, RegistryPath};
use crate::sqlreg::{Db, SqlMode, WireLog};
use crate::wire::DbIdentity;

/// `SmileConnectionFactory.DefaultConnectTimeoutSeconds`.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// `SmileConnectionFactory.DefaultCommandTimeoutSeconds`.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// The identity probe's command timeout.
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(10);

/// SQL errors that make one optional identity field unreadable (`UnreadableFieldErrors`).
const UNREADABLE_FIELD_ERRORS: [i32; 5] = [229, 297, 300, 207, 208];

pub(crate) const CORE_SQL: &str = "\
SELECT COALESCE(CAST(@@SERVERNAME AS nvarchar(256)), CAST(SERVERPROPERTY('ServerName') AS nvarchar(256))) AS Server,
       DB_NAME() AS DatabaseName, d.create_date AS CreateDate, GETDATE() AS PmsNow
FROM sys.databases d WHERE d.database_id = DB_ID()";

pub(crate) const RECOVERY_SQL: &str = "SELECT database_guid AS DatabaseGuid, family_guid AS FamilyGuid FROM sys.database_recovery_status WHERE database_id = DB_ID()";

pub(crate) const BROKER_SQL: &str =
    "SELECT service_broker_guid FROM sys.databases WHERE database_id = DB_ID()";

/// `ForeignSql` with `SmileClerk.App` = `APP` and a 30-day window.
pub(crate) const FOREIGN_SQL: &str = "\
SELECT TOP 1 LastChangeTime FROM Folio WITH (NOLOCK)
WHERE ISNULL(LastChangeClerkID, '') <> 'APP'
  AND LastChangeTime >= DATEADD(day, -30, GETDATE())
ORDER BY LastChangeTime DESC";

/// Where the connection string led, safe to log (no user, no password).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmileTarget {
    /// Host (and `\instance`).
    pub data_source: String,
    /// Database name.
    pub database: String,
}

/// Splits an ADO connection string on `;` outside quotes (both quote styles, as SqlClient).
fn split_parts(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in raw.chars() {
        match (quote, c) {
            (None, '"' | '\'') => {
                quote = Some(c);
                cur.push(c);
            }
            (Some(q), _) if c == q => {
                quote = None;
                cur.push(c);
            }
            (None, ';') => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

/// SqlClient accepts a value in single or double quotes, a doubled quote inside standing
/// for itself (`Server=".";Password='p;w''d'`).
fn unquote(v: &str) -> String {
    let v = v.trim();
    for q in ['\'', '"'] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            let doubled = format!("{q}{q}");
            return v[1..v.len() - 1].replace(&doubled, &q.to_string());
        }
    }
    v.to_owned()
}

fn seconds(key: &str, v: &str) -> Result<Duration, SmileError> {
    v.trim()
        .parse::<u64>()
        .map(Duration::from_secs)
        .map_err(|_| SmileError::Config(format!("connection string key '{key}' is not a number")))
}

/// Turns a .NET (`Microsoft.Data.SqlClient`) connection string into a dl-tds config with
/// the same defaults the .NET agent applies when a key is not declared: connect timeout
/// 15 s, command timeout 30 s, `Encrypt=Mandatory`, `TrustServerCertificate=true`.
///
/// Keys whose meaning differs between SqlClient and dl-tds are translated: SqlClient's
/// `Connect Timeout` is the connect timeout, its `Command Timeout` the statement timeout,
/// and `Trust Server Certificate` / `yes` / `no` spellings are accepted. When `tlsmin` is
/// not declared, TLS 1.0 is accepted as the minimum, because SqlClient on Windows takes
/// whatever SChannel negotiates and older SMILE servers offer no more.
pub fn normalize_connection_string(raw: &str) -> Result<Config, SmileError> {
    if raw.trim().is_empty() {
        return Err(SmileError::Config("empty SMILE connection string".into()));
    }
    let mut kept = Vec::new();
    let mut connect = None;
    let mut command = None;
    let (mut has_encrypt, mut has_trust, mut has_tls_min, mut has_app) =
        (false, false, false, false);
    for part in split_parts(raw) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key: String = k
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        let value = unquote(v);
        match key.as_str() {
            "connecttimeout" | "connectiontimeout" | "timeout" => {
                connect = Some(seconds(&key, &value)?);
            }
            "commandtimeout" => command = Some(seconds(&key, &value)?),
            "trustservercertificate" => {
                has_trust = true;
                let b = match value.to_ascii_lowercase().as_str() {
                    "yes" | "true" => "true",
                    "no" | "false" => "false",
                    other => {
                        return Err(SmileError::Config(format!(
                            "invalid TrustServerCertificate value ({} chars)",
                            other.len()
                        )));
                    }
                };
                kept.push(format!("TrustServerCertificate={b}"));
            }
            "encrypt" => {
                has_encrypt = true;
                kept.push(format!("Encrypt={value}"));
            }
            "tlsmin" => {
                has_tls_min = true;
                kept.push(format!("tlsmin={value}"));
            }
            "applicationintent" => kept.push(format!("ApplicationIntent={value}")),
            "applicationname" | "appname" => {
                has_app = true;
                kept.push(format!("App Name={value}"));
            }
            "hostnameincertificate" => kept.push(format!("HostNameInCertificate={value}")),
            "workstationid" => kept.push(format!("Workstation ID={value}")),
            "packetsize" => kept.push(format!("Packet Size={value}")),
            _ => {
                let quoted = if value.contains(';') || value.contains('"') {
                    format!("\"{}\"", value.replace('"', "\"\""))
                } else {
                    value
                };
                kept.push(format!("{}={quoted}", k.trim()));
            }
        }
    }
    let mut cfg: Config = kept.join(";").parse().map_err(|e: dl_tds::Error| match e {
        dl_tds::Error::Config { key, .. } => {
            SmileError::Config(format!("SMILE connection string rejected (key '{key}')"))
        }
        _ => SmileError::Config("SMILE connection string rejected".into()),
    })?;
    if !has_encrypt {
        cfg = cfg.with_encrypt(Encrypt::Required);
    }
    if !has_trust {
        cfg = cfg.with_trust_server_certificate(true);
    }
    if !has_tls_min {
        cfg = cfg.with_tls_min(TlsVersion::Tls10);
    }
    if !has_app {
        cfg = cfg.with_app_name("dl-agent membership");
    }
    Ok(cfg
        .with_connect_timeout(connect.unwrap_or(DEFAULT_CONNECT_TIMEOUT))
        .with_timeout(Some(command.unwrap_or(DEFAULT_COMMAND_TIMEOUT))))
}

/// SMILE over dl-tds; implements every source trait of [`crate::smile`].
pub struct TdsSmile {
    cfg: Config,
    command_timeout: Duration,
    /// `SET LOCK_TIMEOUT` sent on every new session (background-read connections only).
    lock_timeout_ms: Option<i32>,
    client: Mutex<Option<Client>>,
    warned: Mutex<HashSet<&'static str>>,
    /// The registry executor over this source's own sessions (` + "`sql_mode`" + ` registry).
    registry: Option<RegistryPath>,
    /// Where a test collects what every statement sent.
    wire: Option<WireLog>,
    /// Resolves every statement against the registry and answers nothing (tests).
    check: bool,
}

impl std::fmt::Debug for TdsSmile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TdsSmile")
            .field("target", &self.target())
            .finish_non_exhaustive()
    }
}

impl TdsSmile {
    /// A SMILE source for `connection_string` (not connected yet).
    pub fn new(connection_string: &str) -> Result<TdsSmile, SmileError> {
        let cfg = normalize_connection_string(connection_string)?;
        Ok(TdsSmile {
            command_timeout: cfg.timeout().unwrap_or(DEFAULT_COMMAND_TIMEOUT),
            cfg,
            lock_timeout_ms: None,
            client: Mutex::new(None),
            warned: Mutex::new(HashSet::new()),
            registry: None,
            wire: None,
            check: false,
        })
    }

    /// A source that sends nothing: every statement is resolved against the op registry (a
    /// refusal is recorded on the wire log as ` + "`refused: ...`" + `) and every answer is empty. For the
    /// test that every statement the readers build is registered.
    #[doc(hidden)]
    pub fn for_check(connection_string: &str) -> Result<TdsSmile, SmileError> {
        let mut s = TdsSmile::new(connection_string)?;
        s.check = true;
        Ok(s)
    }

    /// Picks how statements run (RT-2055 R3). ` + "`Registry`" + ` builds the executor over a pool of
    /// this source's own connection settings; it fails only when the embedded op manifest does
    /// not load.
    ///
    /// # Errors
    /// The embedded op manifest does not load.
    pub fn with_mode(mut self, mode: SqlMode) -> Result<TdsSmile, String> {
        self.registry = match mode {
            SqlMode::Legacy => None,
            SqlMode::Registry => Some(RegistryPath::new(&self.cfg)?),
        };
        Ok(self)
    }

    /// The mode in force.
    pub fn mode(&self) -> SqlMode {
        if self.registry.is_some() {
            SqlMode::Registry
        } else {
            SqlMode::Legacy
        }
    }

    /// Records the text and parameters of every statement, whichever mode sends it.
    #[must_use]
    pub fn with_wire_recorder(mut self, log: WireLog) -> TdsSmile {
        self.wire = Some(log);
        self
    }

    /// `OpenBackgroundReadAsync` (RT-0756): a source whose sessions only run background
    /// reads (scans), each opened with `SET LOCK_TIMEOUT` [`BACKGROUND_LOCK_TIMEOUT_MS`].
    /// Never hand it to a writer: its row-lock waits would be cut to 2 s.
    pub fn for_background_reads(connection_string: &str) -> Result<TdsSmile, SmileError> {
        let mut s = TdsSmile::new(connection_string)?;
        s.lock_timeout_ms = Some(BACKGROUND_LOCK_TIMEOUT_MS);
        Ok(s)
    }

    /// The lock timeout this source sets on every session (`None` = SQL Server's default, wait).
    pub fn lock_timeout_ms(&self) -> Option<i32> {
        self.lock_timeout_ms
    }

    /// Host and database, for logs.
    pub fn target(&self) -> SmileTarget {
        let data_source = match self.cfg.instance() {
            Some(i) if !i.is_empty() => format!("{}\\{i}", self.cfg.host()),
            _ => self.cfg.host().to_owned(),
        };
        SmileTarget {
            data_source,
            database: self.cfg.database().to_owned(),
        }
    }

    /// Runs `f` on the connection, opening it first when needed and dropping it when the
    /// session broke. `timeout` overrides the command timeout for this call.
    pub(crate) fn with<T>(
        &self,
        timeout: Option<Duration>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, dl_tds::Error>,
    ) -> Result<T, SmileError> {
        self.read_session(timeout, |c| f(c).map_err(|e| SmileError::from_tds(&e)))
    }

    /// [`Self::session`] for a read: the registry mode rolls its transaction back at the end.
    pub(crate) fn read_session<T, E: From<SmileError>>(
        &self,
        timeout: Option<Duration>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.run(TxKind::Read, timeout, f)
    }

    /// [`Self::with`] for callers with their own error type (the SMILE writers): the same
    /// connect, timeout and broken-session handling.
    pub(crate) fn session<T, E: From<SmileError>>(
        &self,
        timeout: Option<Duration>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.run(TxKind::Write, timeout, f)
    }

    fn run<T, E: From<SmileError>>(
        &self,
        kind: TxKind,
        timeout: Option<Duration>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.check {
            return f(&mut Db::check(self.wire.as_ref()));
        }
        if let Some(rp) = &self.registry {
            let o = Opts {
                kind,
                command_timeout: timeout.unwrap_or(self.command_timeout),
                lock_timeout_ms: self.lock_timeout_ms,
            };
            return rp.run(&o, self.wire.as_ref(), f);
        }
        let mut slot = self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(Client::is_broken) {
            *slot = None;
        }
        if slot.is_none() {
            let mut client = Client::connect(&self.cfg).map_err(|e| SmileError::from_tds(&e))?;
            if let Some(ms) = self.lock_timeout_ms {
                client
                    .batch(&lock_timeout_sql(ms))
                    .map_err(|e| SmileError::from_tds(&e))?;
            }
            // RT-1432: the shared SA_ read layer must exist before any query that calls it.
            if let Err(e) = dl_agent_smile_shared::ensure_installed(&mut client) {
                self.warn_shared_layer(&e);
            }
            *slot = Some(client);
        }
        let Some(client) = slot.as_mut() else {
            return Err(SmileError::Unavailable("connection not open".into()).into());
        };
        let wanted = timeout.unwrap_or(self.command_timeout);
        if let Err(e) = client.set_timeout(Some(wanted)) {
            *slot = None;
            return Err(SmileError::from_tds(&e).into());
        }
        let out = f(&mut Db::client(client, self.wire.as_ref()));
        // A session whose timeout cannot be restored is dropped and reopened next time.
        let restore_failed =
            timeout.is_some() && client.set_timeout(Some(self.command_timeout)).is_err();
        if restore_failed || client.is_broken() {
            *slot = None;
        }
        out
    }

    /// [`Self::session`] for one background read on a connection that also writes (the
    /// terms read on the writer's session): `SET LOCK_TIMEOUT` [`BACKGROUND_LOCK_TIMEOUT_MS`]
    /// before `f`, back to `-1` (wait) after it. A session whose reset fails is dropped, so a
    /// later booking write never inherits the 2 s wait.
    pub(crate) fn background_session<T, E: From<SmileError>>(
        &self,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.lock_timeout_ms.is_some() || self.check {
            return self.read_session(None, f);
        }
        if let Some(rp) = &self.registry {
            let o = Opts {
                kind: TxKind::Read,
                command_timeout: self.command_timeout,
                lock_timeout_ms: Some(BACKGROUND_LOCK_TIMEOUT_MS),
            };
            return rp.run(&o, self.wire.as_ref(), f);
        }
        let mut reset_failed = false;
        let out = self.session(None, |c| {
            c.batch(&lock_timeout_sql(BACKGROUND_LOCK_TIMEOUT_MS))
                .map_err(|e| E::from(SmileError::from_tds(&e)))?;
            let out = f(c);
            reset_failed = c.batch(&lock_timeout_sql(-1)).is_err();
            out
        });
        if reset_failed {
            crate::log::warn(
                "could not reset LOCK_TIMEOUT after a background read; the SMILE session is reopened",
                &[],
            );
            self.drop_session();
        }
        out
    }

    /// Closes the connection; the next call opens a fresh session.
    fn drop_session(&self) {
        *self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// The rows of the first result set.
    pub(crate) fn rows(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, SmileError> {
        self.with(None, |c| {
            Ok(c.query(sql, params)?
                .into_sets()
                .into_iter()
                .next()
                .map(ResultSet::into_rows)
                .unwrap_or_default())
        })
    }

    /// Every result set.
    pub(crate) fn sets(&self, sql: &str, params: &[Param]) -> Result<Vec<Vec<Row>>, SmileError> {
        self.with(None, |c| {
            Ok(c.query(sql, params)?
                .into_sets()
                .into_iter()
                .map(ResultSet::into_rows)
                .collect())
        })
    }

    fn warn_shared_layer(&self, error: &str) {
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if warned.insert("shared SA_ layer") {
            crate::log::warn(
                "shared SA_ read layer is missing and this login cannot install it; earn queries will fail until it is installed",
                &[("error", crate::log::V::S(error))],
            );
        }
    }

    fn warn_once(&self, field: &'static str, number: Option<i32>) {
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if warned.insert(field) {
            crate::log::warn(
                "SMILE identity field not readable with this login; reported without it",
                &[
                    ("field", crate::log::V::S(field)),
                    (
                        "sql_error",
                        crate::log::V::I(i64::from(number.unwrap_or(0))),
                    ),
                ],
            );
        }
    }

    /// Runs an optional identity read: the errors of a login that may not read the field
    /// make it `None`; any other error fails the probe.
    fn optional<T>(
        &self,
        field: &'static str,
        read: impl FnOnce(&TdsSmile) -> Result<Option<T>, SmileError>,
    ) -> Result<Option<T>, SmileError> {
        match read(self) {
            Ok(v) => Ok(v),
            Err(SmileError::Server(n)) if UNREADABLE_FIELD_ERRORS.contains(&n) => {
                self.warn_once(field, Some(n));
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn identity_rows(&self, sql: &str) -> Result<Vec<Row>, SmileError> {
        self.with(Some(IDENTITY_TIMEOUT), |c| {
            Ok(c.query(sql, &[])?
                .into_sets()
                .into_iter()
                .next()
                .map(ResultSet::into_rows)
                .unwrap_or_default())
        })
    }
}

impl SmileHealth for TdsSmile {
    fn ping(&self) -> Result<(), SmileError> {
        if let Some(rp) = &self.registry {
            return rp
                .ping(IDENTITY_TIMEOUT)
                .map_err(|e| SmileError::from_tds(&e));
        }
        self.with(Some(IDENTITY_TIMEOUT), |c| c.ping())
    }
}

impl IdentityProbe for TdsSmile {
    fn read_identity(&self) -> Result<Snapshot, SmileError> {
        let core = self.identity_rows(CORE_SQL)?;
        let core = core
            .first()
            .ok_or_else(|| SmileError::Invalid("sys.databases has no row for DB_ID()".into()))?;
        let server = rows::text(core, "Server")?;
        let database = rows::text(core, "DatabaseName")?;
        if server.trim().is_empty() || database.trim().is_empty() {
            return Err(SmileError::Invalid(
                "SMILE server or database name not readable".into(),
            ));
        }
        let create_date = rows::datetime(core, "CreateDate")?;
        let pms_now = rows::datetime(core, "PmsNow")?;
        let recovery = self.optional("database_guid", |s| {
            let r = s.identity_rows(RECOVERY_SQL)?;
            match r.first() {
                Some(row) => Ok(Some((
                    rows::opt_uuid(row, "DatabaseGuid")?,
                    rows::opt_uuid(row, "FamilyGuid")?,
                ))),
                None => Ok(None),
            }
        })?;
        let (database_guid, family_guid) = recovery.unwrap_or((None, None));
        if database_guid.is_none() {
            self.warn_once("database_guid", None);
        }
        let broker = self.optional("service_broker_guid", |s| {
            let r = s.identity_rows(BROKER_SQL)?;
            r.first()
                .map_or(Ok(None), |row| rows::opt_uuid(row, "service_broker_guid"))
        })?;
        let foreign = self.optional("foreign_activity", |s| {
            let r = s.identity_rows(FOREIGN_SQL)?;
            match r.first() {
                Some(row) => Ok(Some(rows::opt_datetime(row, "LastChangeTime")?)),
                None => Ok(Some(None)),
            }
        })?;
        let (last_foreign_change, foreign_state) = match foreign {
            None => (None, ForeignState::Unreadable),
            Some(None) => (None, ForeignState::NoneInWindow),
            Some(Some(at)) => (Some(at), ForeignState::Known),
        };
        Ok(Snapshot {
            identity: DbIdentity {
                server: server.trim().to_owned(),
                database: database.trim().to_owned(),
                create_date,
                database_guid,
                family_guid,
                service_broker_guid: broker,
            },
            pms_now,
            last_foreign_change,
            foreign_state,
        })
    }
}

/// `SET LOCK_TIMEOUT n` (`SET` takes no parameter; `n` is a number we chose).
pub(crate) fn lock_timeout_sql(ms: i32) -> String {
    format!("SET LOCK_TIMEOUT {ms}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_read_sources_set_a_lock_timeout_of_at_most_two_seconds() {
        let cs = "Server=.;Database=SMILE_FO;User Id=u;Password=p";
        let bg = TdsSmile::for_background_reads(cs).unwrap();
        assert_eq!(bg.lock_timeout_ms(), Some(2_000));
        assert!(
            bg.lock_timeout_ms()
                .is_some_and(|ms| (1..=2_000).contains(&ms))
        );
        assert_eq!(TdsSmile::new(cs).unwrap().lock_timeout_ms(), None);
        assert_eq!(lock_timeout_sql(2_000), "SET LOCK_TIMEOUT 2000");
        assert_eq!(lock_timeout_sql(-1), "SET LOCK_TIMEOUT -1");
    }

    #[test]
    fn dotnet_defaults_apply_only_when_not_declared() {
        let c = normalize_connection_string(
            "Data Source=srv\\SMILE;Initial Catalog=SMILE_FO;User ID=u;Password='p;w''d';MultipleActiveResultSets=True",
        )
        .unwrap();
        assert_eq!(c.host(), "srv");
        assert_eq!(c.instance(), Some("SMILE"));
        assert_eq!(c.database(), "SMILE_FO");
        assert_eq!(c.password(), "p;w'd");
        assert_eq!(c.encrypt(), Encrypt::Required);
        assert!(c.trust_server_certificate());
        assert_eq!(c.tls_min(), TlsVersion::Tls10);
        assert_eq!(c.connect_timeout(), DEFAULT_CONNECT_TIMEOUT);
        assert_eq!(c.timeout(), Some(DEFAULT_COMMAND_TIMEOUT));

        let c = normalize_connection_string(
            "Server=tcp:h,1444;Database=d;User Id=u;Password=p;Encrypt=False;Trust Server Certificate=no;Connect Timeout=5;Command Timeout=60",
        )
        .unwrap();
        assert_eq!(c.port(), Some(1444));
        assert_eq!(c.encrypt(), Encrypt::Off);
        assert!(!c.trust_server_certificate());
        assert_eq!(c.connect_timeout(), Duration::from_secs(5));
        assert_eq!(c.timeout(), Some(Duration::from_secs(60)));
    }

    #[test]
    fn double_quoted_values_are_unquoted() {
        // RT-0164 test PC: the bench writes Server=".";Database="SMILE_FO"; the host "\".\""
        // went to DNS ("No such host is known").
        let c = normalize_connection_string(
            r#"Server=".";Database="SMILE_FO";Integrated Security=true;Password="a""b;c""#,
        )
        .unwrap();
        assert_eq!(c.host(), "localhost");
        assert_eq!(c.database(), "SMILE_FO");
        assert_eq!(c.password(), r#"a"b;c"#);
    }

    #[test]
    fn errors_never_echo_the_connection_string() {
        let e = normalize_connection_string("Server=h;Password=secret;Encrypt=bogus").unwrap_err();
        assert!(!e.to_string().contains("secret") && !e.to_string().contains("bogus"));
        assert!(normalize_connection_string("  ").is_err());
        let e =
            normalize_connection_string("Server=h;Password=secret;Connect Timeout=x").unwrap_err();
        assert!(!e.to_string().contains("secret"));
    }
}
