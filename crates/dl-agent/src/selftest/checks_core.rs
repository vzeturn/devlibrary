//! Core checks that need no hub: identity, private files, the service and its watchdog, the
//! report spool on disk, the declared databases and leftover per-product agents.

use std::path::Path;
use std::time::{Duration, Instant};

use dl_json::Value;

use super::{CORE, Check, Outcome, PROBE_TIMEOUT, bounded};
use crate::cli::App;
use crate::identity::Identity;
use crate::sql::{SQL_FILE, Site, probe, survey};
use crate::watchdog::Service;
use crate::{Error, store};

/// Survey warnings that only describe the site (old engine, Express): shown, not warned.
const INFO_ONLY: [&str; 4] = [
    "engine_pre_2012",
    "compat_below_2012",
    "express_edition",
    "non_vietnamese_code_page",
];

/// The agent identity; also returns it for the hub checks.
pub(crate) fn identity(app: &App, dir: &Path) -> (Check, Option<Identity>) {
    let started = Instant::now();
    let (outcome, id) = match Identity::load(dir) {
        Ok(id) => (
            Outcome::pass(format!(
                "agent {} (tenant {}, site {}), {} hub address(es)",
                id.agent_id,
                id.tenant,
                id.site,
                id.hub_urls.len()
            )),
            Some(id),
        ),
        Err(Error::NotEnrolled) => (
            Outcome::fail(format!("not enrolled: no identity in {}", dir.display())).remedy(
                format!("run `{} enroll --hub <url> --code <code>`", app.service),
            ),
            None,
        ),
        Err(e) => (
            Outcome::fail(format!("identity unreadable: {e}")).remedy(format!(
                "enroll again with `{} enroll --force`",
                app.service
            )),
            None,
        ),
    };
    let check = Check::new(
        CORE,
        "identity",
        "Agent identity",
        outcome,
        started.elapsed(),
    );
    (check, id)
}

#[cfg(unix)]
fn private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode();
    if mode & 0o077 == 0 {
        Ok(())
    } else {
        Err(format!("mode {:o}, want 600", mode & 0o777))
    }
}

#[cfg(windows)]
fn private(path: &Path) -> Result<(), String> {
    let d = dl_winsvc::acl::read(path).map_err(|e| e.to_string())?;
    dl_winsvc::acl::check(&d)
}

#[cfg(not(any(unix, windows)))]
fn private(_: &Path) -> Result<(), String> {
    Ok(())
}

/// Problem with the data directory itself, if any (`Err`: cannot tell).
#[cfg(unix)]
fn dir_problem(dir: &Path) -> Result<Option<String>, String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(dir)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode();
    Ok((mode & 0o002 != 0)
        .then(|| format!("data directory is world-writable ({:o})", mode & 0o777)))
}

#[cfg(windows)]
fn dir_problem(dir: &Path) -> Result<Option<String>, String> {
    use dl_winsvc::acl::{SID_ADMINISTRATORS, SID_LOCAL_SYSTEM};
    let d = dl_winsvc::acl::read(dir).map_err(|e| e.to_string())?;
    Ok(
        (d.owner != SID_LOCAL_SYSTEM && d.owner != SID_ADMINISTRATORS).then(|| {
            format!(
                "data directory owner is {}, not SYSTEM or Administrators",
                d.owner
            )
        }),
    )
}

#[cfg(not(any(unix, windows)))]
fn dir_problem(_: &Path) -> Result<Option<String>, String> {
    Ok(None)
}

/// A warning row while a local control (the `no-update` file, `DL_AGENT_DISABLE_AUTOUPDATE`
/// or a pinned version) keeps this agent from updating by itself.
pub(crate) fn no_update(dir: &Path) -> Option<Check> {
    crate::optout::reason(dir).map(|why| {
        Check::timed(CORE, "no_update", "Automatic updates", || {
            Outcome::warn(format!(
                "{}: this agent never updates by itself (update_now still works)",
                crate::optout::describe(dir, why)
            ))
            .remedy(crate::optout::remedy(why))
        })
    })
}

/// `identity.key` and `sql.json` readable by the service account and administrators only;
/// the data directory owned by them (Windows) or not world-writable (Linux).
pub(crate) fn permissions(dir: &Path) -> Check {
    Check::timed(CORE, "permissions", "Private files locked down", || {
        let files: Vec<_> = ["identity.key", SQL_FILE]
            .into_iter()
            .filter(|f| dir.join(f).exists())
            .collect();
        if files.is_empty() {
            return Outcome::skip("not enrolled: no private files yet");
        }
        let bad: Vec<String> = files
            .iter()
            .filter_map(|f| private(&dir.join(f)).err().map(|why| format!("{f}: {why}")))
            .collect();
        if !bad.is_empty() {
            let remedy = if cfg!(windows) {
                "limit the file to SYSTEM and Administrators: icacls <file> /inheritance:r /grant:r *S-1-5-18:F *S-1-5-32-544:F"
            } else {
                "chmod 600 <file> (owner: the service account)"
            };
            return Outcome::fail(bad.join("; ")).remedy(remedy);
        }
        match dir_problem(dir) {
            Ok(None) => Outcome::pass(format!("{} restricted", files.join(", "))),
            Ok(Some(p)) => Outcome::warn(p)
                .remedy("reinstall from an elevated prompt, or give the directory to SYSTEM/root"),
            Err(e) => Outcome::warn(format!(
                "{} restricted; data directory not readable: {e}",
                files.join(", ")
            )),
        }
    })
}

fn recovery_note(app: &App) -> Outcome {
    match crate::service_watch::recovery(app) {
        Ok(None) => Outcome::pass("running (systemd restarts it)"),
        Ok(Some((actions, reset, non_crash))) => {
            if crate::service_watch::recovery_is_expected(&actions, reset, non_crash) {
                Outcome::pass(format!(
                    "running; recovery {}",
                    crate::service_watch::RECOVERY_LABEL
                ))
            } else {
                Outcome::warn(format!(
                    "running, but recovery is {actions:?} (reset {} s, non-crash failures {non_crash})",
                    reset.as_secs()
                ))
                .remedy("restart the service: it puts the recovery actions back at start")
            }
        }
        Err(e) => Outcome::warn(format!("running; recovery settings unreadable: {e}")),
    }
}

/// The system service: installed, running and (Windows) set to restart on failure. Also
/// returns what the service manager said, for the hub check.
pub(crate) fn service(app: &App) -> (Check, Option<Service>) {
    let title = "Service installed and running";
    if !cfg!(windows) && !cfg!(target_os = "linux") {
        let skip = "services are checked on Windows and Linux (systemd) only";
        return (Check::skip(CORE, "service", title, skip), None);
    }
    let started = Instant::now();
    let start = if cfg!(windows) {
        format!("sc start {}", app.service)
    } else {
        format!("systemctl start {}", app.service)
    };
    let (outcome, state) = match crate::service_watch::probe(app) {
        Ok(Service::Running) => (recovery_note(app), Some(Service::Running)),
        Ok(Service::Missing) => (
            Outcome::fail(format!("service {} is not installed", app.service)).remedy(format!(
                "run `{} install` as Administrator/root",
                app.service
            )),
            Some(Service::Missing),
        ),
        Ok(Service::Disabled) => (
            Outcome::fail("installed but disabled").remedy(if cfg!(windows) {
                format!("sc config {} start= auto, then {start}", app.service)
            } else {
                format!("systemctl enable --now {}", app.service)
            }),
            Some(Service::Disabled),
        ),
        Ok(Service::Stopped) => (
            Outcome::fail("installed but stopped").remedy(start),
            Some(Service::Stopped),
        ),
        Ok(Service::Pending) => (
            Outcome::warn("starting or stopping").remedy("run the self-test again in a minute"),
            Some(Service::Pending),
        ),
        Err(e) => (
            Outcome::fail(format!("cannot ask the service manager: {e}")),
            None,
        ),
    };
    (
        Check::new(CORE, "service", title, outcome, started.elapsed()),
        state,
    )
}

/// The watchdog schedule (scheduled task or systemd timer).
pub(crate) fn watchdog(app: &App) -> Check {
    let title = "Watchdog scheduled";
    if !cfg!(windows) && !cfg!(target_os = "linux") {
        return Check::skip(
            CORE,
            "watchdog",
            title,
            "the watchdog runs on Windows and Linux only",
        );
    }
    Check::timed(
        CORE,
        "watchdog",
        title,
        || match crate::service_watch::watchdog_present(app) {
            Ok(true) => Outcome::pass(if cfg!(windows) {
                format!("scheduled task {}", crate::service_watch::task_name(app))
            } else {
                format!("timer {}-watchdog.timer enabled", app.service)
            }),
            Ok(false) => Outcome::warn("not registered")
                .remedy("restart the service (it registers the watchdog at start) or reinstall"),
            Err(e) => Outcome::warn(format!("cannot tell: {e}")),
        },
    )
}

/// The data directory takes writes and the report spool on disk parses.
pub(crate) fn spool_disk(dir: &Path) -> Outcome {
    let probe_file = dir.join("selftest.probe");
    let write = std::fs::write(&probe_file, b"selftest")
        .and_then(|()| std::fs::read(&probe_file))
        .and_then(|back| {
            std::fs::remove_file(&probe_file)?;
            Ok(back == b"selftest")
        });
    match write {
        Ok(true) => {}
        Ok(false) => return Outcome::fail("data directory reads back other bytes than written"),
        Err(e) => {
            return Outcome::fail(format!("data directory not writable: {e}"))
                .remedy("give the service account write access to the data directory");
        }
    }
    // Read without `Spool::open`: that renames a corrupt file, and the service owns it.
    match store::read_json(&dir.join(super::SPOOL_FILE)) {
        Ok(None) => Outcome::pass("writable; no reports waiting"),
        Ok(Some(v)) => {
            let n = v.as_array().map_or(0, Vec::len);
            Outcome::pass(format!("writable; {n} report(s) waiting"))
        }
        Err(e) => Outcome::warn(format!("report spool unreadable: {e}"))
            .remedy("the service sets a corrupt spool aside at start; restart it"),
    }
}

fn rung(stats: &Value) -> Option<String> {
    stats
        .get("transport")
        .and_then(|t| t.get("rung"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// `; sign-in NTLM, TDS 7.3B, encryption login_only, instance SMILE, port 49172` from the survey's `session`;
/// empty when the server did not say (SQL Server 2005, or the session query failed).
pub(crate) fn signed_in(session: &Value) -> String {
    let get = |k: &str| session.get(k).and_then(Value::as_str);
    let mut parts = Vec::new();
    if let Some(a) = get("auth_scheme") {
        parts.push(format!("sign-in {a}"));
    }
    if let Some(t) = get("tds") {
        parts.push(format!("TDS {t}"));
    }
    if let Some(e) = get("encryption") {
        parts.push(format!("encryption {e}"));
    }
    if let Some(i) = get("instance") {
        parts.push(format!("instance {i}"));
    }
    if let Some(p) = session.get("server_port").and_then(Value::as_u64) {
        parts.push(format!("port {p}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("; {}", parts.join(", "))
    }
}

/// How the session got in, for the hub: `windows auth as NT AUTHORITY\SYSTEM to
/// .\SQLEXPRESS (port 49172)`. `login` is the server's `SUSER_SNAME()` when the survey ran;
/// never a password.
pub(crate) fn reach(transport: &Value, login: Option<&str>) -> String {
    let get = |k: &str| transport.get(k).and_then(Value::as_str);
    let auth = get("auth").unwrap_or("sql");
    let login = login.or_else(|| get("login")).unwrap_or("?");
    let mut server = get("server").unwrap_or("?").to_string();
    if let Some(i) = get("instance") {
        server.push('\\');
        server.push_str(i);
    }
    let port = transport
        .get("resolved_port")
        .and_then(Value::as_u64)
        .or_else(|| transport.get("port").and_then(Value::as_u64));
    match port {
        Some(p) => format!("{auth} auth as {login} to {server} (port {p})"),
        None => format!("{auth} auth as {login} to {server}"),
    }
}

/// One database: connects, reads the survey warnings (C3) and, when the hub sent one with
/// the command, probes the schema requirement (C4).
fn database(
    pool: &crate::sql::SqlPool,
    req: Option<&probe::Requirement>,
    source: Option<&str>,
) -> Outcome {
    let took = match pool.check() {
        Ok(d) => d,
        Err(e) => {
            return Outcome::fail(format!("cannot connect: {e}")).remedy(format!(
                "check the server and the login, then `sql-test {}`",
                pool.name()
            ));
        }
    };
    let stats = pool.stats();
    let transport = rung(&stats);
    let surveyed = pool
        .get()
        .and_then(|mut conn| survey::survey(&mut *conn, transport.as_deref()));
    let login = surveyed
        .as_ref()
        .ok()
        .and_then(|s| s.get("login"))
        .and_then(Value::as_str);
    let mut detail = format!(
        "connected in {} ms over {}; {}",
        took.as_millis(),
        transport.as_deref().unwrap_or("-"),
        reach(&stats["transport"], login)
    );
    if let Ok(s) = &surveyed {
        detail.push_str(&signed_in(&s["session"]));
    }
    if let Some(s) = source {
        detail.push_str("; login reused from ");
        detail.push_str(s);
    }
    let (info, actionable): (Vec<String>, Vec<String>) = match &surveyed {
        Ok(s) => s
            .get("warnings")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .partition(|w| INFO_ONLY.contains(&w.as_str())),
        Err(e) => (Vec::new(), vec![format!("survey failed: {e}")]),
    };
    if let Ok(s) = &surveyed
        && let Some(engine) = s
            .get("engine")
            .and_then(|e| e.get("name"))
            .and_then(Value::as_str)
    {
        detail.push_str(&format!("; {engine}"));
    }
    if !info.is_empty() {
        detail.push_str(&format!("; notes: {}", info.join(", ")));
    }
    let (schema, schema_ok) = match req {
        None => (
            "no schema requirement declared (C4 not probed)".to_string(),
            true,
        ),
        Some(r) => match pool.with(|conn| probe::probe(conn, r)) {
            Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(true) => {
                ("schema requirement met".into(), true)
            }
            Ok(v) => {
                let missing = v.get("missing").map(dl_json::to_string).unwrap_or_default();
                return Outcome::fail(format!("{detail}; schema missing: {missing}"))
                    .remedy("install the module's SQL bundle (sql.install) or ask support");
            }
            Err(e) => (format!("schema probe failed: {e}"), false),
        },
    };
    detail.push_str(&format!("; {schema}"));
    if actionable.is_empty() && schema_ok {
        Outcome::pass(detail)
    } else {
        Outcome::warn(format!("{detail}; warnings: {}", actionable.join(", ")))
            .remedy("see the site survey in the hub console for each warning")
    }
}

/// Every database in `sql.json`. `req` is the optional `{requirement, database?}` the hub
/// sent with the command (the same shape as `sql.probe`).
pub(crate) fn databases(dir: &Path, site: &Site, args: &Value) -> Vec<Check> {
    let title = "Database reachable";
    if let Some(e) = &site.load_error {
        let o = Outcome::fail(format!("{SQL_FILE} rejected: {e}"))
            .remedy("fix the file or declare the databases again with `sql-add`");
        return vec![Check::new(CORE, "sql", title, o, Duration::ZERO)];
    }
    if !dir.join(SQL_FILE).exists() || site.pools.names().is_empty() {
        return vec![Check::skip(
            CORE,
            "sql",
            title,
            "no database declared in sql.json",
        )];
    }
    let req = match args.get("requirement").map(probe::Requirement::from_json) {
        None => None,
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => {
            let o = Outcome::fail(format!("schema requirement in the command is invalid: {e}"));
            return vec![Check::new(CORE, "sql", title, o, Duration::ZERO)];
        }
    };
    let source = crate::sql::setup::source(dir);
    let only = args
        .get("database")
        .and_then(Value::as_str)
        .map(str::to_string);
    site.pools
        .all()
        .into_iter()
        .map(|pool| {
            let id = format!("sql.{}", pool.name());
            let req = req
                .clone()
                .filter(|_| only.as_deref().is_none_or(|o| o == pool.name()));
            let started = Instant::now();
            let source = source.clone();
            let outcome = bounded(&id, PROBE_TIMEOUT * 2, move || {
                database(&pool, req.as_ref(), source.as_deref())
            })
            .unwrap_or_else(|e| Outcome::fail(format!("the database check {e}")));
            Check::new(CORE, &id, title, outcome, started.elapsed())
        })
        .collect()
}
