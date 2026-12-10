//! The `iis.survey` command (RT-1932): a read-only look at the IIS sites of the machine, so
//! the hub can tell which legacy products still run here before it plans a move to the cloud.
//!
//! The survey runs `appcmd list site`, `list app` and `list vdir` (read-only), and for each
//! site names the product it looks like from the file names of the site folder (`web.config`
//! is read only to find product assembly names). The answer carries the site name, binding
//! hosts, physical path, application pool, state and product ids, and nothing else: never a
//! `web.config` value, a connection string or a password. A machine without IIS answers an
//! empty list, not an error.

use std::path::Path;

use dl_json::{Value, json};

/// The products a site can look like, by the assembly name prefix (lower case).
pub const SIGNATURES: &[(&str, &str)] = &[
    ("mm.arrival", "checkin"),
    ("mm.checkin", "checkin"),
    ("smilecheckin", "checkin"),
    ("mm.pdaorder", "pda-order"),
    ("mm.pda", "pda-order"),
    ("mm.inventory", "inventory"),
    ("smileinventory", "inventory"),
    ("mm.membership", "membership"),
];

/// Folder names that mark a Check-In install (lower case, whole path segment).
pub const CHECKIN_FOLDERS: &[&str] = &["checkin", "onlinecheckin", "azolocheckin"];

/// Most sites listed (a runaway `appcmd` answer cannot flood the heartbeat).
pub const MAX_SITES: usize = 64;

/// What the survey needs from the machine; tests fake it.
pub trait IisHost {
    /// The text of `appcmd list <what>`; `None` when IIS (or `appcmd`) is not there.
    fn appcmd(&self, what: &str) -> Option<String>;
    /// File names (not paths) directly inside `dir`; empty when unreadable.
    fn file_names(&self, dir: &Path) -> Vec<String>;
    /// The text of `dir/web.config`, used only to find assembly names.
    fn web_config(&self, dir: &Path) -> Option<String>;
    /// Newest `u_ex*.log` date (`yyyy-mm-dd`) of a site's W3SVC log folder.
    fn newest_log(&self, _site_id: &str) -> Option<String> {
        None
    }
    /// Size in MB of a database from `sys.master_files`; `None` when SQL is not reachable.
    fn database_mb(&self, _database: &str) -> Option<u64> {
        None
    }
    /// The old .NET Check-In agent (`MM.Arrival.Agent` service or folder), as a short text.
    fn legacy_checkin_agent(&self) -> Option<String> {
        None
    }
}

/// One application (or the root) of a site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// IIS path (`/` for the root, `/api`, ...).
    pub path: String,
    /// Physical path of its root virtual directory.
    pub physical_path: String,
    /// Application pool.
    pub app_pool: String,
    /// Products it looks like.
    pub products: Vec<String>,
    /// Database name from its `connectionStrings` (name only, never credentials).
    pub database: Option<String>,
    /// Size of that database in MB, when SQL answered.
    pub database_mb: Option<u64>,
}

/// The database name of the first connection string: `Initial Catalog` or `Database`
/// only. Server, user and password are never read.
pub fn database_of(web_config: &str) -> Option<String> {
    let lower = web_config.to_lowercase();
    for key in ["initial catalog", "database"] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(key) {
            let at = from + i;
            from = at + key.len();
            let before_ok = at == 0
                || !lower[..at]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            let rest = web_config[from..].trim_start();
            let Some(rest) = rest.strip_prefix('=') else {
                continue;
            };
            if !before_ok {
                continue;
            }
            let v: String = rest
                .trim_start()
                .chars()
                .take_while(|c| !matches!(c, ';' | '"' | '\'' | '<'))
                .collect();
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// True when a path has a Check-In folder name as a whole segment.
pub fn checkin_path(path: &str) -> bool {
    path.split(['\\', '/'])
        .any(|seg| CHECKIN_FOLDERS.contains(&seg.to_lowercase().as_str()))
}

/// One surveyed site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// IIS site name.
    pub name: String,
    /// Binding host names (`*` for any), no ports or addresses.
    pub hosts: Vec<String>,
    /// Physical path of the root application.
    pub physical_path: String,
    /// Application pool of the root application.
    pub app_pool: String,
    /// `Started`, `Stopped`, ...
    pub state: String,
    /// Product ids the site looks like (all its applications).
    pub products: Vec<String>,
    /// The root application and every sub-application.
    pub apps: Vec<App>,
    /// Newest IIS log date of the site.
    pub last_log: Option<String>,
}

/// `key:value` pairs inside the trailing `(...)` of an `appcmd list` line; values may hold
/// commas only inside the last pair of a `bindings` list, so the split is by known keys.
fn attr<'a>(line: &'a str, key: &str, next_keys: &[&str]) -> Option<&'a str> {
    // The attribute block starts after the closing quote of the name, so a path such as
    // `C:\Program Files (x86)\app` is not mistaken for it.
    let a = line.find('"')? + 1;
    let b = a + line[a..].find('"')?;
    let open = b + line[b..].find(" (")? + 2;
    let body = line[open..].trim_end();
    let body = body.strip_suffix(')').unwrap_or(body);
    let needle = format!("{key}:");
    let start = if body.starts_with(&needle) {
        needle.len()
    } else {
        body.find(&format!(",{needle}"))? + 1 + needle.len()
    };
    let rest = &body[start..];
    let end = next_keys
        .iter()
        .filter_map(|k| rest.find(&format!(",{k}:")))
        .min()
        .unwrap_or(rest.len());
    Some(rest[..end].trim())
}

/// The quoted name of an `appcmd list` line (`SITE "Default Web Site" (...)`).
fn quoted(line: &str) -> Option<&str> {
    let a = line.find('"')? + 1;
    let b = a + line[a..].find('"')?;
    Some(&line[a..b])
}

/// Hosts of a `bindings` value (`http/*:80:shop.example.com,https/*:443:`): the third
/// `:`-part of each binding, `*` when it is empty.
fn hosts_of(bindings: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for b in bindings.split(',') {
        let Some((_, rest)) = b.split_once('/') else {
            continue;
        };
        let host = rest.splitn(3, ':').nth(2).unwrap_or("").trim();
        let host = if host.is_empty() { "*" } else { host };
        if !out.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            out.push(host.to_string());
        }
    }
    out
}

/// The products named by file names (`*.dll`, `*.exe`) and by `web.config` text.
pub fn products_of(files: &[String], web_config: Option<&str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !found.iter().any(|f| f == id) {
            found.push(id.to_string());
        }
    };
    let lowered: Vec<String> = files.iter().map(|f| f.to_lowercase()).collect();
    let cfg = web_config.map(str::to_lowercase);
    for (prefix, id) in SIGNATURES {
        let by_file = lowered
            .iter()
            .any(|f| f.starts_with(prefix) && (f.ends_with(".dll") || f.ends_with(".exe")));
        let by_cfg = cfg.as_deref().is_some_and(|c| {
            c.match_indices(prefix).any(|(i, _)| {
                c[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|p| !p.is_alphanumeric())
            })
        });
        if by_file || by_cfg {
            add(id);
        }
    }
    found.sort();
    found
}

fn app_of(host: &dyn IisHost, path: String, app_pool: String, physical_path: String) -> App {
    let mut products = Vec::new();
    let mut database = None;
    if !physical_path.is_empty() {
        let root = Path::new(&physical_path);
        let mut files = host.file_names(root);
        files.extend(host.file_names(&root.join("bin")));
        let cfg = host.web_config(root);
        products = products_of(&files, cfg.as_deref());
        if checkin_path(&physical_path) && !products.iter().any(|p| p == "checkin") {
            products.push("checkin".into());
            products.sort();
        }
        database = cfg.as_deref().and_then(database_of);
    }
    let database_mb = database.as_deref().and_then(|d| host.database_mb(d));
    App {
        path,
        physical_path,
        app_pool,
        products,
        database,
        database_mb,
    }
}

/// Surveys the machine: every site with its root application's path and pool.
pub fn survey(host: &dyn IisHost) -> Vec<Site> {
    survey_text(host, host.appcmd("site"))
}

fn survey_text(host: &dyn IisHost, sites: Option<String>) -> Vec<Site> {
    let Some(sites) = sites else {
        return Vec::new();
    };
    let apps_text = host.appcmd("app").unwrap_or_default();
    let vdirs = host.appcmd("vdir").unwrap_or_default();
    let mut out = Vec::new();
    for line in sites.lines().filter(|l| l.trim_start().starts_with("SITE")) {
        let Some(name) = quoted(line) else { continue };
        let keys = ["id", "bindings", "state"];
        let hosts = attr(line, "bindings", &keys)
            .map(hosts_of)
            .unwrap_or_default();
        let state = attr(line, "state", &keys).unwrap_or("").to_string();
        let site_id = attr(line, "id", &keys).unwrap_or("").to_string();
        let root_app = format!("{name}/");
        let app_pool = apps_text
            .lines()
            .filter(|l| l.trim_start().starts_with("APP"))
            .find(|l| quoted(l).is_some_and(|q| q.eq_ignore_ascii_case(&root_app)))
            .and_then(|l| attr(l, "applicationPool", &["applicationPool"]))
            .unwrap_or("")
            .to_string();
        let physical_path = vdirs
            .lines()
            .filter(|l| l.trim_start().starts_with("VDIR"))
            .find(|l| quoted(l).is_some_and(|q| q.eq_ignore_ascii_case(&root_app)))
            .and_then(|l| attr(l, "physicalPath", &["physicalPath"]))
            .unwrap_or("")
            .to_string();
        let mut apps = Vec::new();
        let prefix = format!("{name}/").to_lowercase();
        for al in apps_text
            .lines()
            .filter(|l| l.trim_start().starts_with("APP"))
        {
            let Some(q) = quoted(al) else { continue };
            if !q.to_lowercase().starts_with(&prefix) {
                continue;
            }
            let path = q[name.len()..].to_string();
            let pool = attr(al, "applicationPool", &["applicationPool"])
                .unwrap_or("")
                .to_string();
            let phys = vdirs
                .lines()
                .filter(|l| l.trim_start().starts_with("VDIR"))
                .find(|l| quoted(l).is_some_and(|v| v.eq_ignore_ascii_case(q)))
                .and_then(|l| attr(l, "physicalPath", &["physicalPath"]))
                .unwrap_or("")
                .to_string();
            apps.push(app_of(host, path, pool, phys));
        }
        if apps.is_empty() && !physical_path.is_empty() {
            apps.push(app_of(
                host,
                "/".into(),
                app_pool.clone(),
                physical_path.clone(),
            ));
        }
        let mut products: Vec<String> = apps.iter().flat_map(|a| a.products.clone()).collect();
        products.sort();
        products.dedup();
        let last_log = if site_id.is_empty() {
            None
        } else {
            host.newest_log(&site_id)
        };
        out.push(Site {
            name: name.to_string(),
            hosts,
            physical_path,
            app_pool,
            state,
            products,
            apps,
            last_log,
        });
        if out.len() >= MAX_SITES {
            break;
        }
    }
    out
}

/// The answer of `iis.survey`.
pub fn answer(host: &dyn IisHost) -> Value {
    let text = host.appcmd("site");
    let present = text.is_some();
    let sites = survey_text(host, text);
    let list: Vec<Value> = sites
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "hosts": s.hosts,
                "physical_path": s.physical_path,
                "app_pool": s.app_pool,
                "state": s.state,
                "products": s.products,
                "last_log": s.last_log,
                "apps": s.apps.iter().map(|a| json!({
                    "path": a.path,
                    "physical_path": a.physical_path,
                    "app_pool": a.app_pool,
                    "products": a.products,
                    "database": a.database,
                    "database_mb": a.database_mb,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "iis_present": present,
        "sites": list,
        "legacy_checkin_agent": host.legacy_checkin_agent(),
    })
}

/// The machine's IIS: `%windir%\system32\inetsrv\appcmd.exe`, only on Windows.
pub struct SystemIis;

impl IisHost for SystemIis {
    fn appcmd(&self, what: &str) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        let root = std::env::var("windir").unwrap_or_else(|_| "C:\\Windows".into());
        let exe = Path::new(&root).join("system32/inetsrv/appcmd.exe");
        if !exe.is_file() {
            return None;
        }
        let out = std::process::Command::new(exe)
            .args(["list", what])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn file_names(&self, dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().is_file())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn newest_log(&self, site_id: &str) -> Option<String> {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let dir =
            Path::new(&format!("{drive}\\")).join(format!("inetpub/logs/LogFiles/W3SVC{site_id}"));
        let mut best: Option<String> = None;
        for n in self.file_names(&dir) {
            // u_exYYMMDD.log
            let Some(d) = n.strip_prefix("u_ex").and_then(|r| r.strip_suffix(".log")) else {
                continue;
            };
            if d.len() == 6 && d.bytes().all(|b| b.is_ascii_digit()) {
                let date = format!("20{}-{}-{}", &d[0..2], &d[2..4], &d[4..6]);
                if best.as_ref().is_none_or(|b| date > *b) {
                    best = Some(date);
                }
            }
        }
        best
    }

    fn legacy_checkin_agent(&self) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        let service = std::process::Command::new("sc.exe")
            .args(["query", "MM.Arrival.Agent"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("RUNNING"));
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
        let folder = Path::new(&pf).join("MM-Arrival Agent").is_dir();
        match (service, folder) {
            (Some(true), _) => Some("service running".into()),
            (Some(false), _) => Some("service stopped".into()),
            (None, true) => Some("folder only".into()),
            (None, false) => None,
        }
    }

    fn web_config(&self, dir: &Path) -> Option<String> {
        let text = std::fs::read_to_string(dir.join("web.config")).ok()?;
        // Only product assembly names are ever looked for; cap what is kept in memory.
        Some(text.chars().take(1_000_000).collect())
    }
}

#[cfg(test)]
#[path = "iis_survey_tests.rs"]
mod tests;
