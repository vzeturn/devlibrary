//! `site.survey` (RT-2172): one read-only look at a site before the hub plans its cutover: the
//! IIS sites, the PDA version, the SQL instances and whether IIS and SQL share the host, and the
//! printers. Contract `docs/contracts/rt-verbs.json`.
//!
//! Nothing is written and nothing secret is read: no `web.config` value, no connection string,
//! no password. The IIS part is [`crate::iis_survey::answer`] as `iis.survey` gives it.
//!
//! - **PDA version**: for each IIS application that looks like PDA Order the file version of its
//!   `MM.PDA*.dll`; `legacy_1x` is true when that version is 1.x or the POS database still has
//!   `dbo.Pda_*` tables (the 1.x schema).
//! - **SQL**: the instances registered on the machine with their service state;
//!   `shares_host_with_iis` is true when IIS and at least one SQL instance run here.
//! - **Printers**: the spooler state and each printer with its port type: `tcp` (a standard TCP/IP
//!   port), `usb`, `share` (a \\server\name connection), `lpt`, `com`, `virtual` or `other`.

use std::path::Path;

use dl_json::{Value, json};

use crate::iis_survey::{IisHost, Site};

/// The command kind.
pub const KIND: &str = "site.survey";
/// Most printers listed.
pub const MAX_PRINTERS: usize = 64;
/// Most `Pda_*` table names listed.
pub const MAX_TABLES: usize = 64;

/// One registered SQL Server instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlInstance {
    /// `MSSQLSERVER` for the default instance, else the instance name.
    pub name: String,
    /// `running`, `stopped` or `unknown`.
    pub state: String,
}

/// One printer as the spooler lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printer {
    /// Printer name.
    pub name: String,
    /// Port name (`IP_10.0.0.5`, `USB001`, ...).
    pub port: String,
    /// Driver name.
    pub driver: String,
    /// Whether it is shared from this machine.
    pub shared: bool,
    /// The port's address when it is a TCP/IP port.
    pub address: String,
    /// The port monitor (`TCPMON.DLL`, `USBMON.DLL`, ...).
    pub monitor: String,
}

/// What the survey needs besides IIS; tests fake it.
pub trait SurveyHost: IisHost {
    /// The file version of `path` (`1.2.3.4`); `None` when it has none.
    fn file_version(&self, path: &Path) -> Option<String>;
    /// The `dbo.Pda_*` tables of the POS database; `None` when SQL is not reachable.
    fn pda_tables(&self) -> Option<Vec<String>>;
    /// The SQL instances registered on this machine.
    fn sql_instances(&self) -> Vec<SqlInstance>;
    /// The spooler's state (`running`, `stopped`); `None` when it cannot be read.
    fn spooler_state(&self) -> Option<String>;
    /// The printers; `None` when the spooler cannot be read.
    fn printers(&self) -> Option<Vec<Printer>>;
}

/// The port type of a printer.
pub fn port_type(p: &Printer) -> &'static str {
    let port = p.port.to_uppercase();
    let monitor = p.monitor.to_uppercase();
    if p.name.starts_with("\\\\") || port.starts_with("\\\\") {
        "share"
    } else if monitor.contains("USBMON") || port.starts_with("USB") || port.starts_with("DOT4") {
        "usb"
    } else if monitor.contains("TCPMON") || !p.address.is_empty() || port.starts_with("IP_") {
        "tcp"
    } else if port.starts_with("LPT") {
        "lpt"
    } else if port.starts_with("COM") {
        "com"
    } else if ["FILE:", "NUL:", "PORTPROMPT:", "XPSPORT:", "SHRFAX:", "NUL"]
        .iter()
        .any(|v| port == *v)
    {
        "virtual"
    } else {
        "other"
    }
}

/// The major part of a version text (`1.2.3.4` gives 1).
pub fn major(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

/// `reg query ...\\Instance Names\\SQL` text to the instance names.
pub fn parse_instances(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(kind)) = (parts.next(), parts.next()) else {
            continue;
        };
        if kind.starts_with("REG_") && name.len() <= 64 && !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// `sc query` text to `running`, `stopped` or `unknown`.
pub fn parse_service_state(text: &str) -> &'static str {
    let up = text.to_uppercase();
    if up.contains("RUNNING") {
        "running"
    } else if up.contains("STOPPED") {
        "stopped"
    } else {
        "unknown"
    }
}

/// The printers PowerShell prints as JSON (one object or an array).
pub fn parse_printers(text: &str) -> Option<Vec<Printer>> {
    let v = dl_json::parse(text.trim()).ok()?;
    let items: Vec<&Value> = match &v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![&v],
        _ => return None,
    };
    let s = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
    };
    Some(
        items
            .into_iter()
            .take(MAX_PRINTERS)
            .map(|p| Printer {
                name: s(p, "Name"),
                port: s(p, "PortName"),
                driver: s(p, "DriverName"),
                shared: p.get("Shared").and_then(Value::as_bool).unwrap_or(false),
                address: s(p, "PrinterHostAddress"),
                monitor: s(p, "PortMonitor"),
            })
            .collect(),
    )
}

fn pda_versions(host: &dyn SurveyHost, sites: &[Site]) -> Vec<Value> {
    let mut out = Vec::new();
    for site in sites {
        for app in site
            .apps
            .iter()
            .filter(|a| a.products.iter().any(|p| p == "pda-order"))
        {
            let root = Path::new(&app.physical_path);
            let mut dll = None;
            for dir in [root.join("bin"), root.to_path_buf()] {
                if let Some(n) = host.file_names(&dir).into_iter().find(|n| {
                    let l = n.to_lowercase();
                    l.starts_with("mm.pda") && l.ends_with(".dll")
                }) {
                    dll = Some((dir.join(&n), n));
                    break;
                }
            }
            let (file, version) = match dll {
                Some((path, name)) => (Some(name), host.file_version(&path)),
                None => (None, None),
            };
            out.push(json!({
                "site": site.name,
                "app": app.path,
                "physical_path": app.physical_path,
                "file": file,
                "version": version,
            }));
        }
    }
    out
}

/// The answer of `site.survey`.
pub fn answer(host: &dyn SurveyHost) -> Value {
    let iis = crate::iis_survey::answer(host);
    let sites = crate::iis_survey::survey(host);
    let versions = pda_versions(host, &sites);
    let tables = host.pda_tables();
    let by_version = versions
        .iter()
        .filter_map(|v| v["version"].as_str())
        .any(|v| major(v) == Some(1));
    let by_tables = tables.as_ref().is_some_and(|t| !t.is_empty());
    let instances = host.sql_instances();
    let iis_present = iis["iis_present"].as_bool().unwrap_or(false);
    let printers = host.printers();
    json!({
        "verb": KIND,
        "iis": iis,
        "pda": {
            "apps": versions,
            "pda_tables": tables.as_ref().map(|t| t.iter().take(MAX_TABLES).cloned().collect::<Vec<_>>()),
            "pda_tables_present": tables.as_ref().map(|t| !t.is_empty()),
            "legacy_1x": by_version || by_tables,
            "legacy_reason": if by_version { "file_version" } else if by_tables { "pda_tables" } else { "none" },
        },
        "sql": {
            "instances": instances.iter().map(|i| json!({"name": i.name, "state": i.state})).collect::<Vec<_>>(),
            "iis_present": iis_present,
            "shares_host_with_iis": iis_present && !instances.is_empty(),
        },
        "printers": {
            "spooler": host.spooler_state(),
            "list": printers.as_ref().map(|l| l.iter().map(|p| json!({
                "name": p.name,
                "port": p.port,
                "port_type": port_type(p),
                "driver": p.driver,
                "shared": p.shared,
            })).collect::<Vec<_>>()),
        },
    })
}

/// The machine, on Windows; elsewhere nothing is found.
pub struct SystemSurvey {
    /// The POS database pool, when the site declares one.
    pub pos: Option<std::sync::Arc<crate::sql::SqlPool>>,
}

fn run_text(exe: &str, args: &[&str]) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let out = std::process::Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// PowerShell text that prints every printer with its port as JSON (fixed text, no input).
const PRINTERS_SCRIPT: &str = "$ports=@{}; Get-PrinterPort | ForEach-Object { $ports[$_.Name]=$_ }; \
Get-Printer | ForEach-Object { $p=$ports[$_.PortName]; [pscustomobject]@{ Name=$_.Name; PortName=$_.PortName; DriverName=$_.DriverName; Shared=[bool]$_.Shared; PrinterHostAddress=[string]$p.PrinterHostAddress; PortMonitor=[string]$p.PortMonitor } } | ConvertTo-Json -Compress";

/// The query for `dbo.Pda_*` tables.
pub const PDA_TABLES_SQL: &str =
    "SELECT name FROM sys.tables WHERE name LIKE N'Pda[_]%' ORDER BY name";

impl IisHost for SystemSurvey {
    fn appcmd(&self, what: &str) -> Option<String> {
        crate::iis_survey::SystemIis.appcmd(what)
    }
    fn file_names(&self, dir: &Path) -> Vec<String> {
        crate::iis_survey::SystemIis.file_names(dir)
    }
    fn web_config(&self, dir: &Path) -> Option<String> {
        crate::iis_survey::SystemIis.web_config(dir)
    }
    fn newest_log(&self, site_id: &str) -> Option<String> {
        crate::iis_survey::SystemIis.newest_log(site_id)
    }
    fn legacy_checkin_agent(&self) -> Option<String> {
        crate::iis_survey::SystemIis.legacy_checkin_agent()
    }
}

impl SurveyHost for SystemSurvey {
    fn file_version(&self, path: &Path) -> Option<String> {
        let p = path.to_string_lossy();
        if p.contains('\'') || p.chars().any(char::is_control) {
            return None;
        }
        let script = format!("(Get-Item -LiteralPath '{p}').VersionInfo.FileVersion");
        let text = run_text(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
        )?;
        let v = text.trim();
        (!v.is_empty() && v.len() <= 40).then(|| v.to_string())
    }
    fn pda_tables(&self) -> Option<Vec<String>> {
        use crate::sql::pool::Connection;
        let pool = self.pos.as_ref()?;
        let rows = pool.with(|c| c.query_json(PDA_TABLES_SQL, &[])).ok()?;
        Some(
            rows.iter()
                .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_string))
                .collect(),
        )
    }
    fn sql_instances(&self) -> Vec<SqlInstance> {
        let Some(text) = run_text(
            "reg.exe",
            &[
                "query",
                "HKLM\\SOFTWARE\\Microsoft\\Microsoft SQL Server\\Instance Names\\SQL",
            ],
        ) else {
            return Vec::new();
        };
        parse_instances(&text)
            .into_iter()
            .map(|name| {
                let service = if name == "MSSQLSERVER" {
                    name.clone()
                } else {
                    format!("MSSQL${name}")
                };
                let state = run_text("sc.exe", &["query", &service])
                    .map_or("unknown", |t| parse_service_state(&t));
                SqlInstance {
                    name,
                    state: state.into(),
                }
            })
            .collect()
    }
    fn spooler_state(&self) -> Option<String> {
        run_text("sc.exe", &["query", "Spooler"]).map(|t| parse_service_state(&t).to_string())
    }
    fn printers(&self) -> Option<Vec<Printer>> {
        let text = run_text(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", PRINTERS_SCRIPT],
        )?;
        if text.trim().is_empty() {
            return Some(Vec::new());
        }
        parse_printers(&text)
    }
}

#[cfg(test)]
#[path = "site_survey_tests.rs"]
mod tests;
