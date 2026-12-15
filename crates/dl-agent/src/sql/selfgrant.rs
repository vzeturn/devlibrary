//! SQL self-grant: when the service login cannot open a SMILE database that exists on the
//! server (error 4063 / 4060 / 916) or lacks the grants a module needs, the agent repairs its
//! own access with an administrator login it already holds (RT-2058).
//!
//! * Administrator, in order: a SQL login saved in `sql.json` for another database (the
//!   service's own login is never the administrator), then the SMILE default SQL login
//!   compiled into release builds (`MMEI_BUILD_DEFAULT_SQL_PASSWORD`, overridable with
//!   `DL_AGENT_PDA_SQL_DEFAULT_USER` / `DL_AGENT_PDA_SQL_DEFAULT_PASSWORD`). It must be sysadmin.
//! * It only ever creates the service user in that database and adds it to the least-privilege
//!   roles below plus `GRANT EXECUTE`. It never changes a login's password, never runs
//!   `ALTER LOGIN` or `CREATE LOGIN`, never grants sysadmin or `db_owner` ([`forbidden`] checks
//!   every statement before it runs).
//! * A database that does not exist (online) on the server is skipped.
//! * Setting `sql_self_grant` = `auto` (default) | `off`; at most one attempt per database per hour.

use std::path::Path;
use std::time::Duration;

use dl_json::{Value, json};

use super::secret::{self, AuthMode};
use super::{Connection, SQL_FILE, TdsConnector};
use crate::Error;

/// Config key of the setting (module section of `sql`).
pub const SETTING_KEY: &str = "sql_self_grant";
/// Logins the agent never creates users for or changes (same list as the restore-test verb).
pub const PROTECTED_USERS: [&str; 2] = ["smile", "smilepms"];
/// Optional extra roles the module section may declare (only [`EXTRA_ROLES`] are honoured).
pub const ROLES_KEY: &str = "sql_self_grant_roles";
/// Problem report code.
pub const REPORT_CODE: &str = "sql_self_grant";
/// At most one attempt per database in this time.
pub const RETRY_AFTER: Duration = Duration::from_secs(3600);
/// Roles every SMILE database gives the service login (same as the DBA script of `sql-setup`).
pub const BASE_ROLES: [&str; 2] = ["db_datareader", "db_datawriter"];
/// Roles a module section may add (bundle install needs DDL).
pub const EXTRA_ROLES: [&str; 1] = ["db_ddladmin"];
/// Errors that mean "no user in that database": 4060, 4063 cannot open database, 916 not a user.
pub const TRIGGER_ERRORS: [i32; 3] = [4060, 4063, 916];
/// Environment variable naming the default login.
pub const DEFAULT_USER_ENV: &str = "DL_AGENT_PDA_SQL_DEFAULT_USER";
/// Environment variable holding the default login's password.
pub const DEFAULT_PASSWORD_ENV: &str = "DL_AGENT_PDA_SQL_DEFAULT_PASSWORD";
/// The SMILE default SQL login.
pub const DEFAULT_USER: &str = "smile";

/// The default login's password baked into the release build (empty in other builds).
pub fn build_default_password() -> &'static str {
    option_env!("MMEI_BUILD_DEFAULT_SQL_PASSWORD").unwrap_or("")
}

/// `sql_self_grant`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Repair (default).
    Auto,
    /// Never touch SQL Server.
    Off,
}

/// The setting in a module config; anything but `off` is `auto`.
pub fn setting(config: &Value) -> Setting {
    match config.get(SETTING_KEY).and_then(Value::as_str) {
        Some(s) if s.eq_ignore_ascii_case("off") => Setting::Off,
        _ => Setting::Auto,
    }
}

/// What the service login needs in a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    /// Database roles.
    pub roles: Vec<String>,
    /// `GRANT EXECUTE` on the database.
    pub execute: bool,
}

impl Want {
    /// The base grants plus the allowed extra roles the config declares.
    pub fn from_config(config: &Value) -> Want {
        let mut roles: Vec<String> = BASE_ROLES.iter().map(|r| (*r).to_string()).collect();
        if let Some(extra) = config.get(ROLES_KEY).and_then(Value::as_array) {
            for r in extra.iter().filter_map(Value::as_str) {
                if EXTRA_ROLES.contains(&r) && !roles.iter().any(|x| x == r) {
                    roles.push(r.to_string());
                }
            }
        }
        Want {
            roles,
            execute: true,
        }
    }
}

/// What the service login holds in a database now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The database exists and is online.
    pub db_exists: bool,
    /// A database user exists for the login.
    pub user_exists: bool,
    /// Database roles the user is a member of.
    pub roles: Vec<String>,
    /// The user holds EXECUTE on the database.
    pub execute: bool,
}

/// The decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Setting off.
    Off,
    /// The database is not on the server (or not online).
    Absent,
    /// Nothing to add (already fine, or the error is not an access one).
    NoChange,
    /// Create the user when `create_user` and add these.
    Repair {
        /// `CREATE USER` first.
        create_user: bool,
        /// Roles to add.
        roles: Vec<String>,
        /// `GRANT EXECUTE`.
        execute: bool,
    },
}

/// Whether the connect error number (None: found by the survey, not a connect failure) asks
/// for a repair.
pub fn triggers(number: Option<i32>) -> bool {
    number.is_none_or(|n| TRIGGER_ERRORS.contains(&n))
}

/// Decides what to do. Pure: no I/O.
pub fn decide(setting: Setting, number: Option<i32>, state: &State, want: &Want) -> Plan {
    if setting == Setting::Off {
        return Plan::Off;
    }
    if !triggers(number) {
        return Plan::NoChange;
    }
    if !state.db_exists {
        return Plan::Absent;
    }
    let roles: Vec<String> = want
        .roles
        .iter()
        .filter(|r| !state.roles.iter().any(|h| h.eq_ignore_ascii_case(r)))
        .cloned()
        .collect();
    let execute = want.execute && !state.execute;
    if state.user_exists && roles.is_empty() && !execute {
        return Plan::NoChange;
    }
    Plan::Repair {
        create_user: !state.user_exists,
        roles,
        execute,
    }
}

/// The SQL error number in a pool error text (`(number 4063, state …)`).
pub fn error_number(message: &str) -> Option<i32> {
    let rest = message.split("(number ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn bracket(name: &str) -> String {
    name.replace(']', "]]")
}

fn literal(name: &str) -> String {
    name.replace('\'', "''")
}

/// Runs `inner` in the context of database `db` from a session on any database.
fn in_db(db: &str, inner: &str) -> String {
    format!(
        "EXEC [{}].sys.sp_executesql N'{}'",
        bracket(db),
        literal(inner)
    )
}

/// The statements of a repair, in order. Pinned by tests.
pub fn statements(db: &str, user: &str, plan: &Plan) -> Vec<String> {
    let Plan::Repair {
        create_user,
        roles,
        execute,
    } = plan
    else {
        return Vec::new();
    };
    let (n, b) = (literal(user), bracket(user));
    let mut out = Vec::new();
    if *create_user {
        out.push(in_db(
            db,
            &format!("IF USER_ID(N'{n}') IS NULL CREATE USER [{b}] FOR LOGIN [{b}]"),
        ));
    }
    for role in roles {
        out.push(in_db(
            db,
            &format!("EXEC sp_addrolemember N'{}', N'{n}'", literal(role)),
        ));
    }
    if *execute {
        out.push(in_db(db, &format!("GRANT EXECUTE TO [{b}]")));
    }
    out
}

/// Whether `sql` would change a login, grant a server role or take ownership: such a
/// statement is never run.
pub fn forbidden(sql: &str) -> bool {
    let s = sql
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    [
        "alter login",
        "create login",
        "drop login",
        "with password",
        "sp_password",
        "sp_addsrvrolemember",
        "alter server",
        "sysadmin",
        "securityadmin",
        "serveradmin",
        "db_owner",
        "db_securityadmin",
    ]
    .iter()
    .any(|k| s.contains(k))
}

/// One administrator identity to try; `label` never holds a password.
#[derive(Clone)]
pub struct Candidate {
    /// `sql.json:<database>` or `build-default:<login>`.
    pub label: String,
    /// Where to sign in (master).
    pub config: dl_tds::Config,
}

/// An administrator session on the server.
pub trait Session {
    /// The login is sysadmin.
    fn is_sysadmin(&mut self) -> Result<bool, Error>;
    /// What `user` holds in `db`.
    fn state(&mut self, db: &str, user: &str) -> Result<State, Error>;
    /// Runs one repair statement.
    fn run(&mut self, sql: &str) -> Result<(), Error>;
}

/// Opens administrator sessions (a fake in tests).
pub trait Opener {
    /// Signs in as `candidate`.
    fn open(&self, candidate: &Candidate) -> Result<Box<dyn Session>, Error>;
}

fn count(rows: &[Value], key: &str) -> i64 {
    rows.first()
        .and_then(|r| r.get(key))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

impl<T: Connection> Session for T {
    fn is_sysadmin(&mut self) -> Result<bool, Error> {
        let rows = self.query_json("SELECT CAST(IS_SRVROLEMEMBER('sysadmin') AS int) AS v", &[])?;
        Ok(count(&rows, "v") == 1)
    }

    fn state(&mut self, db: &str, user: &str) -> Result<State, Error> {
        let p = [("@db", db), ("@u", user)];
        let exists = self.query_json(
            "SELECT COUNT(*) AS n FROM sys.databases WHERE name = @db AND state = 0",
            &p[..1],
        )?;
        if count(&exists, "n") == 0 {
            return Ok(State::default());
        }
        let d = bracket(db);
        let user_exists = self.query_json(
            &format!("SELECT COUNT(*) AS n FROM [{d}].sys.database_principals WHERE name = @u AND type IN ('S','U','G')"),
            &p[1..],
        )?;
        let roles = self.query_json(
            &format!(
                "SELECT r.name AS name FROM [{d}].sys.database_role_members m \
                 JOIN [{d}].sys.database_principals r ON r.principal_id = m.role_principal_id \
                 JOIN [{d}].sys.database_principals u ON u.principal_id = m.member_principal_id \
                 WHERE u.name = @u"
            ),
            &p[1..],
        )?;
        let execute = self.query_json(
            &format!(
                "SELECT COUNT(*) AS n FROM [{d}].sys.database_permissions p \
                 JOIN [{d}].sys.database_principals u ON u.principal_id = p.grantee_principal_id \
                 WHERE u.name = @u AND p.class = 0 AND p.permission_name = 'EXECUTE' AND p.state IN ('G','W')"
            ),
            &p[1..],
        )?;
        Ok(State {
            db_exists: true,
            user_exists: count(&user_exists, "n") > 0,
            roles: roles
                .iter()
                .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_string))
                .collect(),
            execute: count(&execute, "n") > 0,
        })
    }

    fn run(&mut self, sql: &str) -> Result<(), Error> {
        Connection::run(self, sql, &[])
    }
}

/// Opens real sessions.
pub struct Live;

impl Opener for Live {
    fn open(&self, candidate: &Candidate) -> Result<Box<dyn Session>, Error> {
        use super::Connector;
        let client = TdsConnector::from_config(candidate.config.clone()).connect()?;
        Ok(Box::new(client))
    }
}

/// What to repair.
pub struct Request<'a> {
    /// Database name (an `sql.json` key).
    pub db: &'a str,
    /// The service login's user name.
    pub user: &'a str,
    /// SQL error that asked for it (None: the survey found a missing grant).
    pub number: Option<i32>,
    /// Setting.
    pub setting: Setting,
    /// Needed grants.
    pub want: Want,
}

/// How a repair ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Setting off.
    Off,
    /// Database not on the server.
    Absent,
    /// Nothing to add.
    NoChange,
    /// Grants applied.
    Repaired,
    /// Could not repair.
    Failed,
}

impl Status {
    /// Short name for the report.
    pub fn name(self) -> &'static str {
        match self {
            Status::Off => "off",
            Status::Absent => "absent",
            Status::NoChange => "no_change",
            Status::Repaired => "repaired",
            Status::Failed => "failed",
        }
    }
}

/// The result of one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Database.
    pub db: String,
    /// Service user.
    pub user: String,
    /// Outcome.
    pub status: Status,
    /// User created.
    pub created_user: bool,
    /// Roles added.
    pub roles: Vec<String>,
    /// EXECUTE granted.
    pub execute: bool,
    /// Which administrator was used (never its password).
    pub admin: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
}

impl Outcome {
    fn new(req: &Request<'_>, status: Status) -> Outcome {
        Outcome {
            db: req.db.to_string(),
            user: req.user.to_string(),
            status,
            created_user: false,
            roles: Vec::new(),
            execute: false,
            admin: None,
            error: None,
        }
    }

    /// Worth a problem report: something was changed or tried.
    pub fn reportable(&self) -> bool {
        matches!(self.status, Status::Repaired | Status::Failed)
    }

    /// The report context and heartbeat detail: db, user, roles, ok.
    pub fn to_json(&self) -> Value {
        let mut roles: Vec<Value> = self.roles.iter().map(|r| Value::from(r.as_str())).collect();
        if self.execute {
            roles.push(Value::from("EXECUTE"));
        }
        json!({
            "db": self.db.as_str(),
            "user": self.user.as_str(),
            "roles": Value::Array(roles),
            "created_user": self.created_user,
            "ok": self.status != Status::Failed,
            "status": self.status.name(),
            "admin": self.admin.as_deref(),
            "error": self.error.as_deref(),
        })
    }

    /// The report text.
    pub fn message(&self) -> String {
        match self.status {
            Status::Repaired => format!(
                "{}: gave {} access ({}) with the administrator login {}",
                self.db,
                self.user,
                self.grants_text(),
                self.admin.as_deref().unwrap_or("?")
            ),
            _ => format!(
                "{}: could not give {} access: {}",
                self.db,
                self.user,
                self.error.as_deref().unwrap_or("unknown")
            ),
        }
    }

    fn grants_text(&self) -> String {
        let mut parts = Vec::new();
        if self.created_user {
            parts.push("created the user".to_string());
        }
        parts.extend(self.roles.iter().cloned());
        if self.execute {
            parts.push("EXECUTE".into());
        }
        parts.join(", ")
    }
}

/// Runs one self-grant: finds a usable administrator, decides from the server's state and
/// applies the plan.
pub fn repair(req: &Request<'_>, candidates: &[Candidate], opener: &dyn Opener) -> Outcome {
    if req.setting == Setting::Off {
        return Outcome::new(req, Status::Off);
    }
    if !triggers(req.number) {
        return Outcome::new(req, Status::NoChange);
    }
    if PROTECTED_USERS
        .iter()
        .any(|p| req.user.eq_ignore_ascii_case(p))
    {
        let mut out = Outcome::new(req, Status::Failed);
        out.error = Some(format!("{} is a protected login: left untouched", req.user));
        return out;
    }
    let mut notes = Vec::new();
    for cand in candidates {
        let mut session = match opener.open(cand) {
            Ok(s) => s,
            Err(e) => {
                notes.push(format!("{}: {e}", cand.label));
                continue;
            }
        };
        match session.is_sysadmin() {
            Ok(true) => {}
            Ok(false) => {
                notes.push(format!("{}: not sysadmin", cand.label));
                continue;
            }
            Err(e) => {
                notes.push(format!("{}: {e}", cand.label));
                continue;
            }
        }
        let mut out = Outcome::new(req, Status::Failed);
        out.admin = Some(cand.label.clone());
        let state = match session.state(req.db, req.user) {
            Ok(s) => s,
            Err(e) => {
                out.error = Some(format!("reading grants: {e}"));
                return out;
            }
        };
        let plan = decide(req.setting, req.number, &state, &req.want);
        let (create_user, roles, execute) = match &plan {
            Plan::Off => return Outcome::new(req, Status::Off),
            Plan::Absent => return Outcome::new(req, Status::Absent),
            Plan::NoChange => return Outcome::new(req, Status::NoChange),
            Plan::Repair {
                create_user,
                roles,
                execute,
            } => (*create_user, roles.clone(), *execute),
        };
        for sql in statements(req.db, req.user, &plan) {
            if forbidden(&sql) {
                out.error = Some("refused: statement would change a login or a server role".into());
                return out;
            }
            if let Err(e) = session.run(&sql) {
                out.error = Some(e.to_string());
                return out;
            }
        }
        out.status = Status::Repaired;
        out.created_user = create_user;
        out.roles = roles;
        out.execute = execute;
        return out;
    }
    let mut out = Outcome::new(req, Status::Failed);
    out.error = Some(if notes.is_empty() {
        "no administrator login is available (no other SQL login in sql.json and no default login in this build)".to_string()
    } else {
        format!("no usable administrator login: {}", notes.join("; "))
    });
    out
}

/// The login SQL Server sees for the service on a connection.
pub fn service_user(config: &dl_tds::Config) -> String {
    match AuthMode::of(config) {
        AuthMode::Sql => config.user().to_string(),
        AuthMode::Windows => super::setup::service_login(
            config.host(),
            &std::env::var("COMPUTERNAME").unwrap_or_default(),
            &std::env::var("USERDOMAIN").unwrap_or_default(),
        ),
    }
}

/// `base`'s server with a SQL login, signing in to master.
pub fn admin_config(base: &dl_tds::Config, user: &str, password: &str) -> dl_tds::Config {
    let mut c = dl_tds::Config::new(base.host())
        .with_app_name("dl-agent")
        .with_encrypt(base.encrypt())
        .credentials(user, password)
        .with_database("master");
    if let Some(i) = base.instance().filter(|i| !i.is_empty()) {
        c = c.with_instance(i);
    }
    if let Some(p) = base.port() {
        c = c.with_port(p);
    }
    c
}

/// The administrators to try for `db`, from the declared databases (`doc` is `sql.json`)
/// and the default login (`env` reads the environment, `build_password` is the compiled one).
pub fn candidates(
    doc: &Value,
    db: &str,
    service: &str,
    env: &dyn Fn(&str) -> Option<String>,
    build_password: &str,
) -> Vec<Candidate> {
    candidates_with(doc, db, service, env, build_password, None)
}

/// [`candidates`] with the server to use for the default login when `sql.json` declares no
/// database to take it from (the installer, RT-3438).
pub fn candidates_with(
    doc: &Value,
    db: &str,
    service: &str,
    env: &dyn Fn(&str) -> Option<String>,
    build_password: &str,
    fallback: Option<dl_tds::Config>,
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut base: Option<dl_tds::Config> = None;
    if let Some(dbs) = doc.get("databases").and_then(Value::as_object) {
        for (name, entry) in dbs.iter() {
            let Ok((conn, AuthMode::Sql)) = secret::resolve(entry) else {
                continue;
            };
            let Ok(cfg) = conn.parse::<dl_tds::Config>() else {
                continue;
            };
            if name == db {
                base = Some(cfg);
                continue;
            }
            if cfg.user().eq_ignore_ascii_case(service) || cfg.password().is_empty() {
                continue;
            }
            let key = (
                cfg.host().to_ascii_lowercase(),
                cfg.user().to_ascii_lowercase(),
            );
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push(Candidate {
                label: format!("sql.json:{name}"),
                config: admin_config(&cfg, cfg.user(), cfg.password()),
            });
        }
    }
    let user = env(DEFAULT_USER_ENV)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_USER.to_string());
    let password = env(DEFAULT_PASSWORD_ENV)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| build_password.to_string());
    if let Some(base) = base.or_else(|| first_config(doc)).or(fallback)
        && !password.is_empty()
        && !user.eq_ignore_ascii_case(service)
    {
        out.push(Candidate {
            label: format!("build-default:{user}"),
            config: admin_config(&base, &user, &password),
        });
    }
    out
}

fn first_config(doc: &Value) -> Option<dl_tds::Config> {
    doc.get("databases")?
        .as_object()?
        .iter()
        .find_map(|(_, e)| secret::resolve(e).ok()?.0.parse().ok())
}

/// One of the SMILE databases the modules use (any case).
pub fn is_smile_db(db: &str) -> bool {
    super::setup::SMILE_DATABASES
        .iter()
        .any(|d| d.eq_ignore_ascii_case(db))
}

/// The whole live repair for `db` declared in the data directory's `sql.json`.
pub fn run_live(
    data_dir: &Path,
    db: &str,
    number: Option<i32>,
    config: &Value,
    opener: &dyn Opener,
) -> Outcome {
    let setting = setting(config);
    let fail = |user: &str, e: String| Outcome {
        db: db.to_string(),
        user: user.to_string(),
        status: Status::Failed,
        created_user: false,
        roles: Vec::new(),
        execute: false,
        admin: None,
        error: Some(e),
    };
    let doc = match crate::store::read_json(&data_dir.join(SQL_FILE)) {
        Ok(d) => d.unwrap_or(Value::Null),
        Err(e) => return fail("", format!("sql.json: {e}")),
    };
    let own = doc
        .get("databases")
        .and_then(|d| d.get(db))
        .map(secret::resolve);
    let cfg = match own {
        Some(Ok((conn, _))) => match conn.parse::<dl_tds::Config>() {
            Ok(c) => c,
            Err(e) => return fail("", format!("connection string: {e}")),
        },
        Some(Err(e)) => return fail("", e.to_string()),
        // A SMILE database the modules need counts as declared (RT-3438): it lives on the
        // server of any declared database, signed in as the same login.
        None if is_smile_db(db) => match first_config(&doc) {
            Some(c) => c.with_database(db),
            None => {
                return fail(
                    "",
                    format!("{db} is not declared and sql.json has no server"),
                );
            }
        },
        None => return fail("", format!("{db} is not declared")),
    };
    let user = service_user(&cfg);
    let cands = candidates(
        &doc,
        db,
        &user,
        &|n| std::env::var(n).ok(),
        build_default_password(),
    );
    repair(
        &Request {
            db,
            user: &user,
            number,
            setting,
            want: Want::from_config(config),
        },
        &cands,
        opener,
    )
}

#[cfg(test)]
#[path = "selfgrant_tests.rs"]
mod tests;
