//! The host part of the diagnostic: the machine, and the services, scheduled tasks and
//! processes that look like an e-invoice sender.
//!
//! On Windows the three lists come from fixed read-only commands run from the system folder
//! (`schtasks /query`, and `Get-WmiObject` for services and processes through
//! `powershell.exe`; no shell, no user text on the command line), whose CSV output the
//! parsers below keep when a name or command carries a sender pattern. The parsers run on every
//! OS so they are tested everywhere; elsewhere each section says it is not supported.

use dl_json::{Map, Value};

use super::{MAX_STRING, Report, clean, clip, matches};

/// The machine, the OS, the build, and whether the SQL Server of `dsn` looks like this machine.
pub fn host(sql_dsn: &str, build: &str, machine: &str) -> Value {
    let mut m = Map::new();
    m.insert("machine", machine);
    m.insert("os", std::env::consts::OS);
    m.insert("agent_build", build);
    let server = dsn_server(sql_dsn);
    if let Some((host, instance)) = &server {
        let name = if instance.is_empty() {
            host.clone()
        } else {
            format!("{host}\\{instance}")
        };
        m.insert("sql_server", clean(&name, MAX_STRING));
    }
    let local = server
        .as_ref()
        .map_or("unknown", |(h, _)| sql_host_local(h, machine));
    m.insert("sql_local", local);
    Value::Object(m)
}

/// The host and instance of a connection string (`sqlserver://user:pw@host:port/instance?...`
/// or `Server=host\instance;...`); `None` for blank or unreadable text.
fn dsn_server(dsn: &str) -> Option<(String, String)> {
    let dsn = dsn.trim();
    if dsn.is_empty() {
        return None;
    }
    if let Some((_, rest)) = dsn.split_once("://") {
        let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(authority_end);
        let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if let Some(v6) = hostport.strip_prefix('[') {
            v6.split(']').next().unwrap_or("")
        } else {
            hostport.split(':').next().unwrap_or("")
        };
        let instance = tail
            .strip_prefix('/')
            .and_then(|t| t.split('?').next())
            .unwrap_or("");
        return (!host.is_empty()).then(|| (host.to_owned(), instance.to_owned()));
    }
    let lower = dsn.to_ascii_lowercase();
    let at = lower.find("server=")? + "server=".len();
    let value = dsn[at..].split(';').next()?.trim();
    let value = value.strip_prefix("tcp:").unwrap_or(value);
    let (h, i) = value.split_once('\\').unwrap_or((value, ""));
    let h = h.split(',').next().unwrap_or("");
    (!h.is_empty()).then(|| (h.to_owned(), i.to_owned()))
}

/// Whether `host` names this machine: `yes` for loopback and the machine's own name, else
/// `unknown` (the Go agent also answers `no` for an IP outside the machine's interface
/// addresses; std cannot list them). DNS is not asked.
pub fn sql_host_local(host: &str, machine: &str) -> &'static str {
    let host = host.trim();
    let low = host.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "" | "." | "localhost" | "(local)" | "127.0.0.1" | "::1"
    ) {
        return "yes";
    }
    if !machine.is_empty()
        && (host.eq_ignore_ascii_case(machine)
            || low.starts_with(&format!("{}.", machine.to_ascii_lowercase())))
    {
        return "yes";
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if ip.is_loopback() {
            return "yes";
        }
        return "unknown";
    }
    "unknown"
}

/// RFC 4180 rows (quoted fields may hold commas, quotes and line breaks); a lazy quote inside an
/// unquoted field is kept; a BOM is dropped.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            _ => field.push(c),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| !(r.len() == 1 && r[0].is_empty()));
    rows
}

/// A column of `schtasks /query /fo csv /v`: its English header, the position it has on every
/// Windows version (the fallback for a localised header row), and the field it feeds.
const SCHTASKS_COLUMNS: [(&str, usize, &str); 7] = [
    ("taskname", 1, "task_name"),
    ("next run time", 2, "next_run"),
    ("status", 3, "status"),
    ("last run time", 5, "last_run"),
    ("last result", 6, "last_result"),
    ("task to run", 8, "task_to_run"),
    ("run as user", 14, "run_as"),
];

/// The tasks of `schtasks /query /fo csv /v` whose name or command carries a sender pattern.
/// The header row repeats once per task folder and a task with several triggers has several
/// rows: both are folded. Columns are mapped by header name; on a localised header the
/// standard positions are used and the raw row is kept as well.
pub fn parse_schtasks_csv(data: &str) -> Vec<Value> {
    let mut header: Option<Vec<String>> = None;
    let mut index: [Option<usize>; 7] = [None; 7];
    let mut known = false;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in parse_csv(data) {
        if row.len() < 2 {
            continue;
        }
        match &header {
            None => {
                known = true;
                for (n, (name, _, _)) in SCHTASKS_COLUMNS.iter().enumerate() {
                    index[n] = row.iter().position(|h| h.trim().eq_ignore_ascii_case(name));
                    known &= index[n].is_some();
                }
                header = Some(row);
                continue;
            }
            Some(h) if *h == row => continue,
            Some(_) => {}
        }
        let field = |n: usize| -> &str {
            let col = index[n].unwrap_or(SCHTASKS_COLUMNS[n].1);
            row.get(col).map_or("", String::as_str)
        };
        let (name, run, raw) = (
            field(0),
            field(5),
            if known {
                String::new()
            } else {
                row.join(" | ")
            },
        );
        if !matches(&[name, run, &raw]) || !seen.insert((name.to_owned(), run.to_owned())) {
            continue;
        }
        let mut m = Map::new();
        m.insert("task_name", clip(name, MAX_STRING));
        for (key, n, max) in [
            ("status", 2, 64),
            ("next_run", 1, 64),
            ("last_run", 3, 64),
            ("last_result", 4, 64),
        ] {
            let v = clip(field(n), max);
            if !v.is_empty() {
                m.insert(key, v);
            }
        }
        let cmd = clean(run, MAX_STRING);
        if !cmd.is_empty() {
            m.insert("task_to_run", cmd);
        }
        let user = clip(field(6), 128);
        if !user.is_empty() {
            m.insert("run_as", user);
        }
        let raw = clean(&raw, MAX_STRING);
        if !raw.is_empty() {
            m.insert("raw", raw);
        }
        out.push(Value::Object(m));
    }
    out
}

/// The header row of a PowerShell `ConvertTo-Csv` answer maps names to columns.
fn by_header(rows: Vec<Vec<String>>) -> Vec<std::collections::HashMap<String, String>> {
    let mut rows = rows.into_iter();
    let Some(head) = rows.next() else {
        return Vec::new();
    };
    rows.map(|r| {
        head.iter()
            .cloned()
            .zip(r.into_iter().chain(std::iter::repeat(String::new())))
            .collect()
    })
    .collect()
}

fn get<'a>(m: &'a std::collections::HashMap<String, String>, k: &str) -> &'a str {
    m.get(k).map_or("", String::as_str)
}

/// Services (`Get-WmiObject Win32_Service | ConvertTo-Csv`: Name, DisplayName, State, StartMode,
/// DelayedAutoStart, PathName) that match a sender pattern.
pub fn parse_services_csv(data: &str) -> Vec<Value> {
    by_header(parse_csv(data))
        .iter()
        .filter(|s| matches(&[get(s, "Name"), get(s, "DisplayName"), get(s, "PathName")]))
        .map(|s| {
            let start = match (
                get(s, "StartMode").to_ascii_lowercase().as_str(),
                get(s, "DelayedAutoStart"),
            ) {
                ("auto", d) if d.eq_ignore_ascii_case("true") => "auto_delayed".to_owned(),
                ("auto", _) => "auto".to_owned(),
                ("", _) => "unknown".to_owned(),
                (other, _) => other.to_owned(),
            };
            let state = get(s, "State").to_ascii_lowercase().replace(' ', "_");
            let mut m = Map::new();
            m.insert("name", clip(get(s, "Name"), 256));
            m.insert("display_name", clip(get(s, "DisplayName"), 256));
            m.insert(
                "state",
                if state.is_empty() {
                    "unknown".into()
                } else {
                    state
                },
            );
            m.insert("start_type", start);
            m.insert("binary_path", clean(get(s, "PathName"), MAX_STRING));
            Value::Object(m)
        })
        .collect()
}

/// Whether a running process belongs in the report: its image name carries a sender pattern, or
/// it runs from a folder whose path contains "smile".
pub fn keep_process(image: &str, path: &str) -> bool {
    if matches(&[image]) {
        return true;
    }
    let dir = path.to_ascii_lowercase();
    dir.rfind(['\\', '/'])
        .is_some_and(|i| dir[..i].contains("smile"))
}

/// Processes (`Get-WmiObject Win32_Process | ConvertTo-Csv`: Name, ProcessId, ExecutablePath)
/// that match.
pub fn parse_processes_csv(data: &str) -> Vec<Value> {
    by_header(parse_csv(data))
        .iter()
        .filter(|p| keep_process(get(p, "Name"), get(p, "ExecutablePath")))
        .map(|p| {
            let mut m = Map::new();
            m.insert("image", clip(get(p, "Name"), 256));
            m.insert(
                "pid",
                get(p, "ProcessId").trim().parse::<u64>().unwrap_or(0),
            );
            let path = clip(get(p, "ExecutablePath"), MAX_STRING);
            if !path.is_empty() {
                m.insert("path", path);
            }
            Value::Object(m)
        })
        .collect()
}

/// Fills the services, tasks and processes sections (each independent: an error stays in its
/// section) and caps each at 100 items.
pub fn collect_os(r: &mut Report) {
    match platform::services() {
        Ok(items) => r.services.items = items,
        Err(e) => r.services.error = e,
    }
    match platform::tasks() {
        Ok(items) => r.tasks.items = items,
        Err(e) => r.tasks.error = e,
    }
    match platform::processes() {
        Ok(items) => r.processes.items = items,
        Err(e) => r.processes.error = e,
    }
    r.services.cap(100);
    r.tasks.cap(100);
    r.processes.cap(100);
}

#[cfg(windows)]
mod platform {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use dl_json::Value;

    use super::{parse_processes_csv, parse_schtasks_csv, parse_services_csv};

    /// Bounds each read-only command.
    const CMD_TIMEOUT: Duration = Duration::from_secs(30);
    /// CREATE_NO_WINDOW.
    const NO_WINDOW: u32 = 0x0800_0000;

    fn system32(exe: &str) -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32\{exe}")
    }

    /// Runs a program from the system folder with a fixed argument list and returns its stdout.
    fn run(exe: &str, args: &[&str]) -> Result<String, String> {
        let mut child = Command::new(exe)
            .args(args)
            .creation_flags(NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start {exe}: {e}"))?;
        let mut stdout = child.stdout.take().ok_or("no stdout pipe")?;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            stdout.read_to_end(&mut buf).map(|_| buf)
        });
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if start.elapsed() < CMD_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{exe}: timed out after {CMD_TIMEOUT:?}"));
                }
                Err(e) => return Err(format!("wait for {exe}: {e}")),
            }
        };
        let bytes = reader
            .join()
            .map_err(|_| format!("{exe}: reader panicked"))?
            .map_err(|e| format!("read {exe}: {e}"))?;
        if !status.success() {
            return Err(format!("{exe} exited with {status}"));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn powershell(script: &str) -> Result<String, String> {
        run(
            &system32(r"WindowsPowerShell\v1.0\powershell.exe"),
            &[
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ],
        )
    }

    pub fn services() -> Result<Vec<Value>, String> {
        powershell(
            "Get-WmiObject Win32_Service | Select-Object Name,DisplayName,State,StartMode,DelayedAutoStart,PathName | ConvertTo-Csv -NoTypeInformation",
        )
        .map(|o| parse_services_csv(&o))
        .map_err(|e| format!("list services: {e}"))
    }

    pub fn tasks() -> Result<Vec<Value>, String> {
        run(&system32("schtasks.exe"), &["/query", "/fo", "csv", "/v"])
            .map(|o| parse_schtasks_csv(&o))
            .map_err(|e| format!("schtasks /query: {e}"))
    }

    pub fn processes() -> Result<Vec<Value>, String> {
        powershell(
            "Get-WmiObject Win32_Process | Select-Object Name,ProcessId,ExecutablePath | ConvertTo-Csv -NoTypeInformation",
        )
        .map(|o| parse_processes_csv(&o))
        .map_err(|e| format!("list processes: {e}"))
    }
}

#[cfg(not(windows))]
mod platform {
    use dl_json::Value;

    const NOT_SUPPORTED: &str = "not supported on this OS";

    pub fn services() -> Result<Vec<Value>, String> {
        Err(NOT_SUPPORTED.into())
    }
    pub fn tasks() -> Result<Vec<Value>, String> {
        Err(NOT_SUPPORTED.into())
    }
    pub fn processes() -> Result<Vec<Value>, String> {
        Err(NOT_SUPPORTED.into())
    }
}
