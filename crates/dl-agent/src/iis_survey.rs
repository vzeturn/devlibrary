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
    ("mm.pdaorder", "pda-order"),
    ("mm.pda", "pda-order"),
    ("mm.inventory", "inventory"),
    ("smileinventory", "inventory"),
    ("mm.membership", "membership"),
];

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
    /// Product ids the site looks like.
    pub products: Vec<String>,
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

/// Surveys the machine: every site with its root application's path and pool.
pub fn survey(host: &dyn IisHost) -> Vec<Site> {
    survey_text(host, host.appcmd("site"))
}

fn survey_text(host: &dyn IisHost, sites: Option<String>) -> Vec<Site> {
    let Some(sites) = sites else {
        return Vec::new();
    };
    let apps = host.appcmd("app").unwrap_or_default();
    let vdirs = host.appcmd("vdir").unwrap_or_default();
    let mut out = Vec::new();
    for line in sites.lines().filter(|l| l.trim_start().starts_with("SITE")) {
        let Some(name) = quoted(line) else { continue };
        let keys = ["id", "bindings", "state"];
        let hosts = attr(line, "bindings", &keys)
            .map(hosts_of)
            .unwrap_or_default();
        let state = attr(line, "state", &keys).unwrap_or("").to_string();
        let root_app = format!("{name}/");
        let app_pool = apps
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
        let products = if physical_path.is_empty() {
            Vec::new()
        } else {
            let root = Path::new(&physical_path);
            let mut files = host.file_names(root);
            files.extend(host.file_names(&root.join("bin")));
            products_of(&files, host.web_config(root).as_deref())
        };
        out.push(Site {
            name: name.to_string(),
            hosts,
            physical_path,
            app_pool,
            state,
            products,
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
            })
        })
        .collect();
    json!({"iis_present": present, "sites": list})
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

    fn web_config(&self, dir: &Path) -> Option<String> {
        let text = std::fs::read_to_string(dir.join("web.config")).ok()?;
        // Only product assembly names are ever looked for; cap what is kept in memory.
        Some(text.chars().take(1_000_000).collect())
    }
}

#[cfg(test)]
#[path = "iis_survey_tests.rs"]
mod tests;
