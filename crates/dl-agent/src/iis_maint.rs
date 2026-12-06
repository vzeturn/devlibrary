//! `iis.maintenance` (RT-2172): puts one IIS site into maintenance and takes it out again, so the
//! hub can finish a cutover with nobody on site.
//!
//! - Arguments `{mode: "on"|"off", site}`; `site` is the IIS site name. Contract
//!   `docs/contracts/rt-verbs.json`.
//! - `on` is refused unless SMILE_POS has no open check and no open KDS ticket (the queries are
//!   in [`crate::iis_maint_queries`]; a guard that cannot be read refuses too). Then it writes
//!   `app_offline.htm` into the site folder (marked as ours) and stops the site's application pool.
//! - `off` is the reverse: it removes `app_offline.htm` only when it carries our marker (a file
//!   somebody else put there is never touched) and starts the pool.
//! - Both are idempotent: a site already in the asked state answers `changed: false` and runs
//!   neither guard nor change. Every call (done, unchanged or refused) is audited through the
//!   `audit` callback (a problem report plus a log line).

use std::path::{Path, PathBuf};

use dl_json::{Value, json};

use crate::iis_maint_queries::GUARDS;

/// The command kind.
pub const KIND: &str = "iis.maintenance";
/// The file IIS serves instead of the application while it exists.
pub const OFFLINE_FILE: &str = "app_offline.htm";
/// The marker that says dl-agent wrote the file.
pub const MARKER: &str = "<!-- dl-agent maintenance -->";
/// What visitors see (static text, no site data).
pub const PAGE: &str = "<!-- dl-agent maintenance -->\r\n<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Maintenance</title></head><body><h1>Maintenance</h1><p>This site is being moved. Please try again in a few minutes.</p></body></html>\r\n";
/// Longest site name taken.
pub const MAX_SITE: usize = 128;

/// One site as IIS lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteRef {
    /// Physical path of the root application.
    pub physical_path: String,
    /// Its application pool.
    pub app_pool: String,
    /// Whether another site (or an application of another site) runs in the same pool.
    pub pool_shared: bool,
}

/// What the verb needs from the machine; tests fake it.
pub trait IisControl {
    /// The site by name (case-insensitive); `None` when IIS or the site is not there.
    fn site(&self, name: &str) -> Option<SiteRef>;
    /// The text of a file; `None` when it does not exist or cannot be read.
    fn read_file(&self, path: &Path) -> Option<String>;
    /// Writes a file.
    ///
    /// # Errors
    /// The I/O error text.
    fn write_file(&self, path: &Path, text: &str) -> Result<(), String>;
    /// Removes one file.
    ///
    /// # Errors
    /// The I/O error text.
    fn remove_file(&self, path: &Path) -> Result<(), String>;
    /// `Started`, `Stopped`, ...; `None` when unknown.
    fn pool_state(&self, pool: &str) -> Option<String>;
    /// Stops an application pool.
    ///
    /// # Errors
    /// The tool's error text.
    fn stop_pool(&self, pool: &str) -> Result<(), String>;
    /// Starts an application pool.
    ///
    /// # Errors
    /// The tool's error text.
    fn start_pool(&self, pool: &str) -> Result<(), String>;
}

/// Reads the guard counts of SMILE_POS.
pub trait Guard {
    /// The single number a `SELECT COUNT(*) AS n` returns.
    ///
    /// # Errors
    /// Why it could not be read.
    fn count(&self, sql: &str) -> Result<u64, String>;
}

/// One checked call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `true` for `on`.
    pub on: bool,
    /// The IIS site name.
    pub site: String,
}

/// Checks the arguments; the error never repeats a value.
///
/// # Errors
/// What is wrong, as text.
pub fn parse(args: &Value) -> Result<Request, String> {
    let on = match args.get("mode").and_then(Value::as_str) {
        Some("on") => true,
        Some("off") => false,
        _ => return Err(format!("{KIND}: mode must be on or off")),
    };
    let site = args.get("site").and_then(Value::as_str).unwrap_or("");
    if site.is_empty()
        || site.len() > MAX_SITE
        || site.starts_with('-')
        || site.chars().any(|c| c.is_control() || c == '"')
    {
        return Err(format!(
            "{KIND}: site is missing or not a plain one-line name"
        ));
    }
    Ok(Request {
        on,
        site: site.to_string(),
    })
}

fn answer(req: &Request, state: &str, changed: bool, code: Option<&str>, guard: Value) -> Value {
    let mut v = json!({
        "verb": KIND,
        "mode": if req.on { "on" } else { "off" },
        "site": req.site,
        "state": state,
        "changed": changed,
        "guard": guard,
    });
    if let (Some(code), Value::Object(m)) = (code, &mut v) {
        m.insert("code", code);
    }
    v
}

fn refused(req: &Request, code: &str, guard: Value) -> (bool, Value) {
    (false, answer(req, "refused", false, Some(code), guard))
}

/// Reads every guard; the first one that is not zero (or cannot be read) names the refusal.
fn check_guard(guard: &dyn Guard) -> (Option<&'static str>, Value) {
    let mut seen = dl_json::Map::new();
    let mut code = None;
    for (name, sql) in GUARDS {
        match guard.count(sql) {
            Ok(n) => {
                seen.insert(*name, n);
                if n > 0 && code.is_none() {
                    code = Some(if *name == "open_checks" {
                        "OPEN_CHECKS"
                    } else {
                        "KDS_TICKETS"
                    });
                }
            }
            Err(_) => {
                seen.insert(*name, Value::Null);
                code = Some("GUARD_UNREADABLE");
            }
        }
    }
    (code, Value::Object(seen))
}

fn offline_path(site: &SiteRef) -> PathBuf {
    Path::new(&site.physical_path).join(OFFLINE_FILE)
}

/// Runs the verb; returns `(ok, answer)`. `audit(action, detail)` is called once per call.
pub fn handle(
    args: &Value,
    ctl: &dyn IisControl,
    guard: &dyn Guard,
    audit: &dyn Fn(&str, &str),
) -> (bool, String) {
    let req = match parse(args) {
        Ok(r) => r,
        Err(why) => {
            audit("refused", "bad arguments");
            let v = json!({"verb": KIND, "state": "refused", "changed": false, "code": "BAD_ARGUMENTS", "error": why});
            return (false, v.to_string());
        }
    };
    let (ok, v) = run(&req, ctl, guard);
    let state = v["state"].as_str().unwrap_or("");
    let code = v["code"].as_str().unwrap_or("");
    audit(
        if ok { "done" } else { "refused" },
        &format!(
            "site={} mode={} state={state} changed={} code={code}",
            req.site,
            if req.on { "on" } else { "off" },
            v["changed"].as_bool().unwrap_or(false)
        ),
    );
    (ok, v.to_string())
}

fn run(req: &Request, ctl: &dyn IisControl, guard: &dyn Guard) -> (bool, Value) {
    let Some(site) = ctl.site(&req.site) else {
        return refused(req, "SITE_NOT_FOUND", Value::Null);
    };
    if site.physical_path.is_empty() || site.app_pool.is_empty() {
        return refused(req, "SITE_NOT_FOUND", Value::Null);
    }
    if req.on && site.pool_shared {
        return refused(req, "POOL_SHARED", Value::Null);
    }
    let file = offline_path(&site);
    let existing = ctl.read_file(&file);
    let ours = existing.as_deref().is_some_and(|t| t.contains(MARKER));
    if existing.is_some() && !ours {
        return refused(req, "FOREIGN_APP_OFFLINE", Value::Null);
    }
    let pool_stopped = ctl
        .pool_state(&site.app_pool)
        .is_some_and(|s| s.eq_ignore_ascii_case("Stopped"));
    if req.on {
        if ours && pool_stopped {
            return (true, answer(req, "on", false, None, Value::Null));
        }
        let (code, seen) = check_guard(guard);
        if let Some(code) = code {
            return refused(req, code, seen);
        }
        if !ours && let Err(e) = ctl.write_file(&file, PAGE) {
            dl_log::warn!("iis.maintenance: cannot write app_offline.htm"; error = e.as_str());
            return refused(req, "WRITE_FAILED", seen);
        }
        if !pool_stopped && let Err(e) = ctl.stop_pool(&site.app_pool) {
            dl_log::warn!("iis.maintenance: cannot stop the pool"; error = e.as_str());
            return refused(req, "POOL_STOP_FAILED", seen);
        }
        return (true, answer(req, "on", true, None, seen));
    }
    // Only our own marked page shows that we stopped the pool: without it a stopped pool is someone else's
    // doing and stays as it is.
    if !ours {
        return (true, answer(req, "off", false, None, Value::Null));
    }
    if let Err(e) = ctl.remove_file(&file) {
        dl_log::warn!("iis.maintenance: cannot remove app_offline.htm"; error = e.as_str());
        return refused(req, "REMOVE_FAILED", Value::Null);
    }
    if pool_stopped && let Err(e) = ctl.start_pool(&site.app_pool) {
        dl_log::warn!("iis.maintenance: cannot start the pool"; error = e.as_str());
        return refused(req, "POOL_START_FAILED", Value::Null);
    }
    (true, answer(req, "off", true, None, Value::Null))
}

/// The machine's IIS: `appcmd.exe` and the site folder, only on Windows.
pub struct SystemIisControl;

fn appcmd_exe() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let root = std::env::var("windir").unwrap_or_else(|_| "C:\\Windows".into());
    let exe = Path::new(&root).join("system32/inetsrv/appcmd.exe");
    exe.is_file().then_some(exe)
}

fn appcmd(args: &[&str]) -> Result<String, String> {
    let exe = appcmd_exe().ok_or("IIS (appcmd) is not on this machine")?;
    let out = std::process::Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(text.chars().take(300).collect())
    }
}

impl IisControl for SystemIisControl {
    fn site(&self, name: &str) -> Option<SiteRef> {
        let sites = crate::iis_survey::survey(&crate::iis_survey::SystemIis);
        let s = sites.iter().find(|s| s.name.eq_ignore_ascii_case(name))?;
        let pool_shared = sites.iter().any(|o| {
            !o.name.eq_ignore_ascii_case(&s.name)
                && (o.app_pool.eq_ignore_ascii_case(&s.app_pool)
                    || o.apps
                        .iter()
                        .any(|a| a.app_pool.eq_ignore_ascii_case(&s.app_pool)))
        });
        Some(SiteRef {
            physical_path: s.physical_path.clone(),
            app_pool: s.app_pool.clone(),
            pool_shared,
        })
    }
    fn read_file(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
    fn write_file(&self, path: &Path, text: &str) -> Result<(), String> {
        std::fs::write(path, text).map_err(|e| e.to_string())
    }
    fn remove_file(&self, path: &Path) -> Result<(), String> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
    fn pool_state(&self, pool: &str) -> Option<String> {
        let name = format!("/apppool.name:{pool}");
        appcmd(&["list", "apppool", &name, "/text:state"]).ok()
    }
    fn stop_pool(&self, pool: &str) -> Result<(), String> {
        appcmd(&["stop", "apppool", &format!("/apppool.name:{pool}")]).map(|_| ())
    }
    fn start_pool(&self, pool: &str) -> Result<(), String> {
        appcmd(&["start", "apppool", &format!("/apppool.name:{pool}")]).map(|_| ())
    }
}

/// The guard over one SMILE_POS pool.
pub struct PoolGuard(pub std::sync::Arc<crate::sql::SqlPool>);

impl Guard for PoolGuard {
    fn count(&self, sql: &str) -> Result<u64, String> {
        use crate::sql::pool::Connection;
        let rows = self
            .0
            .with(|c| c.query_json(sql, &[]))
            .map_err(|e| e.to_string())?;
        rows.first()
            .and_then(|r| r.get("n"))
            .and_then(Value::as_u64)
            .ok_or_else(|| "the guard query returned no number".to_string())
    }
}

#[cfg(test)]
#[path = "iis_maint_tests.rs"]
mod tests;
