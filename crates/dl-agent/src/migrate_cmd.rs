//! `migrate.run` and `migrate.status` (RT-1932): the hub moves a legacy on-prem site to the
//! cloud one module at a time and follows the progress.
//!
//! - `migrate.run {module, site_ref, dry_run, cloud_url}` (contract `migrate-run/1`, ADR 0014,
//!   fixture `docs/contracts/migrate-run.json`): for `arrival` the agent runs the module's own
//!   tool `<data dir>/tools/Migrate-Iis.ps1 -NonInteractive -CloudUrl <url> [-SitePath <folder>]
//!   [-DryRun]` (PowerShell, no shell string, one-line arguments). `site_ref` is an IIS site
//!   name (resolved to its folder on this machine) or the folder itself; a name no IIS site has
//!   leaves `-SitePath` out, so the tool finds the Arrival site itself (RT-2153). The agent
//!   installs the tool from its embedded copy ([`MIGRATE_IIS`]) before each run. The product's one-time
//!   token travels in `commands.secret` and arrives as `args.env` (`DL_AGENT_MIGRATION_TOKEN`),
//!   like `attach`, never in argv; the tool reads it as `MM_MIGRATION_TOKEN` ([`TOOL_VARS`]). For
//!   `pda-sync` the command is rewritten to the module's own `legacy.export` ([`rewrite`]),
//!   whose dry run is `commit = false`.
//! - A missing `dry_run` means a dry run: a real run must be asked for.
//! - The answer and the stored status carry a state and number counts only: no row data, no
//!   tool output, no secret. The status of the last run per module is kept in
//!   `<data dir>/migrate-status.json`; `migrate.status` returns it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dl_json::{Map, Value, json};

use crate::command::Command;

/// The command that runs a migration.
pub const RUN: &str = "migrate.run";
/// The command that reads the status of the migrations.
pub const STATUS: &str = "migrate.status";
/// Modules `migrate.run` knows.
pub const MODULES: &[&str] = &["arrival", "pda-sync"];
/// Longest the migration tool may run.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(1800);
/// Prefix every variable the hub may set must carry.
pub const VAR_PREFIX: &str = "DL_AGENT_";
/// Hub variable -> the name the product tool reads (ADR 0014). Other `DL_AGENT_*` pass as they are.
pub const TOOL_VARS: &[(&str, &str)] = &[
    ("DL_AGENT_MIGRATION_TOKEN", "MM_MIGRATION_TOKEN"),
    (
        "DL_AGENT_MIGRATION_CONNECTION_STRING",
        "MM_MIGRATION_CONNECTION_STRING",
    ),
];
/// The product tool, vendored byte for byte from azolo-checkinonline
/// `deploy/migrate/Migrate-Iis.ps1` at commit c4961082 (RT-2153). It ships inside the signed
/// agent binary, so nothing is downloaded; [`install_tool`] writes it to `<data dir>/tools`.
pub const MIGRATE_IIS: &[u8] = include_bytes!("../../../deploy/migrate/Migrate-Iis.ps1");
/// File name of the tool under `<data dir>/tools`.
pub const MIGRATE_IIS_NAME: &str = "Migrate-Iis.ps1";
/// Most characters of the tool's own error text kept in the answer.
const MAX_TOOL_ERROR: usize = 300;

/// Prefix of the result line `Migrate-Iis.ps1 -NonInteractive` prints last.
pub const RESULT_PREFIX: &str = "MM_MIGRATION_RESULT=";
const MAX_COUNTS: usize = 32;
const STATES: &[&str] = &["dry_run_ok", "running", "done", "failed", "partial"];

/// One checked `migrate.run`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `arrival` or `pda-sync`.
    pub module: String,
    /// The site to move (an IIS site name or its physical path); one line.
    pub site_ref: String,
    /// Whether nothing may be written or sent.
    pub dry_run: bool,
    /// The product cloud the tool sends to (`https://`, or `http://localhost`); required for `arrival`.
    pub cloud_url: Option<String>,
    /// Process variables for the tool (the one-time code).
    pub vars: BTreeMap<String, String>,
}

/// Checks the arguments; the error never repeats a value.
pub fn parse(args: &Value) -> Result<Request, String> {
    let module = args.get("module").and_then(Value::as_str).unwrap_or("");
    if !MODULES.contains(&module) {
        return Err(format!(
            "{RUN}: module must be one of {}",
            MODULES.join(", ")
        ));
    }
    let site_ref = args.get("site_ref").and_then(Value::as_str).unwrap_or("");
    if site_ref.is_empty()
        || site_ref.len() > 260
        || site_ref.starts_with('-')
        || site_ref.chars().any(char::is_control)
    {
        return Err(format!(
            "{RUN}: site_ref is missing or not a plain one-line name"
        ));
    }
    let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    let cloud_url = args
        .get("cloud_url")
        .and_then(Value::as_str)
        .map(str::to_string);
    if cloud_url.as_deref().is_some_and(|u| !cloud_url_ok(u)) {
        return Err(format!(
            "{RUN}: cloud_url must be one https:// address (or http://localhost)"
        ));
    }
    if module == "arrival" && cloud_url.is_none() {
        return Err(format!("{RUN}: cloud_url is missing"));
    }
    let mut vars = BTreeMap::new();
    if let Some(map) = args.get("env").and_then(Value::as_object) {
        for (k, v) in map.iter() {
            let v = v.as_str().unwrap_or("");
            if !k.starts_with(VAR_PREFIX) || v.chars().any(|c| c == '\0' || c == '\n' || c == '\r')
            {
                return Err(format!(
                    "{RUN}: only one-line {VAR_PREFIX}* variables are allowed"
                ));
            }
            vars.insert(k.to_string(), v.to_string());
        }
    }
    Ok(Request {
        module: module.to_string(),
        site_ref: site_ref.to_string(),
        dry_run,
        cloud_url,
        vars,
    })
}

/// The address check of `Migrate-Iis.ps1 -CloudUrl`, plus one line, no spaces, at most 300.
fn cloud_url_ok(u: &str) -> bool {
    let scheme = u.starts_with("https://")
        || u.starts_with("http://localhost")
        || u.starts_with("http://127.0.0.1");
    scheme && u.len() <= 300 && !u.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Whether `site_ref` is a folder (`D:\iis\x`, `\\srv\share`) rather than an IIS site name.
pub fn is_path(site_ref: &str) -> bool {
    site_ref.contains('\\') || site_ref.contains('/') || site_ref.chars().nth(1) == Some(':')
}

/// The variables the tool gets: hub names mapped by [`TOOL_VARS`], others unchanged.
pub fn tool_vars(vars: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    vars.iter()
        .map(|(k, v)| {
            let to = TOOL_VARS
                .iter()
                .find(|(from, _)| from == k)
                .map_or(k.as_str(), |(_, to)| to);
            (to.to_string(), v.clone())
        })
        .collect()
}

/// The arguments of `Migrate-Iis.ps1` for a checked request and the site's folder; without a
/// folder `-SitePath` is left out and the tool looks for the Arrival site itself.
pub fn tool_args(req: &Request, site_path: Option<&str>) -> Vec<String> {
    let mut args = vec!["-NonInteractive".to_string()];
    if let Some(u) = &req.cloud_url {
        args.extend(["-CloudUrl".to_string(), u.clone()]);
    }
    if let Some(p) = site_path {
        args.extend(["-SitePath".to_string(), p.to_string()]);
    }
    if req.dry_run {
        args.push("-DryRun".into());
    }
    args
}

/// The folder of an IIS site on this machine (`%VAR%` expanded); `None` when no site has
/// that name (case-insensitive) or IIS is not there.
pub fn iis_site_path(name: &str) -> Option<String> {
    let iis = crate::iis_survey::SystemIis;
    crate::iis_survey::survey(&iis)
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(name) && !s.physical_path.is_empty())
        .map(|s| expand_vars(&s.physical_path))
}

/// `%NAME%` replaced by the variable's value; an unknown name is left as written.
pub fn expand_vars(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else { break };
        out.push_str(&rest[..start]);
        let name = &after[..end];
        match std::env::var(name) {
            Ok(v) if !name.is_empty() => out.push_str(&v),
            _ => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Sends `migrate.run`/`migrate.status` without a module to the `sys` module.
pub fn route(mut cmd: Command) -> Command {
    if cmd.module.is_none() && (cmd.kind == RUN || cmd.kind == STATUS) {
        cmd.module = Some("sys".into());
    }
    cmd
}

/// The `legacy.export` command a `pda-sync` `migrate.run` becomes; `None` for any other
/// command. `site_ref` is the site folder; `commit` is the opposite of `dry_run`.
pub fn rewrite(cmd: &Command) -> Option<Command> {
    if cmd.kind != RUN || cmd.args.get("module").and_then(Value::as_str) != Some("pda-sync") {
        return None;
    }
    let req = parse(&cmd.args).ok()?;
    let mut args = Map::new();
    args.insert("source", Value::String("auto".into()));
    args.insert("site_root", Value::String(req.site_ref));
    args.insert("commit", Value::Bool(!req.dry_run));
    args.insert("allow_live", Value::Bool(false));
    args.insert("prefer_legacy", Value::Bool(false));
    args.insert("viet_qr_only", Value::Bool(false));
    args.insert("reason", Value::String(format!("migrate.run {}", cmd.id)));
    Some(Command {
        id: cmd.id.clone(),
        kind: "legacy.export".into(),
        module: Some("pda-sync".into()),
        args: Value::Object(args),
        expires_at: cmd.expires_at,
    })
}

/// Runs the module's tool; tests fake it.
pub trait ToolRunner {
    /// Runs `script` with `args` and `vars`; `(exit code, stdout)`, `None` code on a start
    /// failure or a timeout.
    fn run(
        &self,
        script: &Path,
        args: &[String],
        vars: &BTreeMap<String, String>,
    ) -> (Option<i32>, String);
}

/// Longest a dry run may take (RT-2191): a dry run writes nothing, so a longer one is stuck.
pub const DRY_RUN_TIMEOUT: Duration = Duration::from_secs(300);
/// Most tool output kept (the tail: the result line is printed last); the rest is dropped.
pub const OUTPUT_CAP: usize = 4 * 1024 * 1024;

/// PowerShell on the machine, no console input, killed after [`TOOL_TIMEOUT`]
/// ([`DRY_RUN_TIMEOUT`] for a `-DryRun`).
pub struct PowerShell;

/// Runs `p` with its stdout drained on a reader thread (a full pipe would block the child
/// forever while the parent only polls `try_wait`), keeping the last `cap` bytes. `(exit
/// code, stdout)`; `None` code on a start failure or after `timeout` (the child is killed).
pub fn run_capped(mut p: Process, timeout: Duration, cap: usize) -> (Option<i32>, String) {
    p.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = p.spawn() else {
        return (None, String::new());
    };
    let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let reader = child.stdout.take().map(|mut out| {
        let kept = std::sync::Arc::clone(&kept);
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 65536];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut k = kept.lock().unwrap_or_else(|e| e.into_inner());
                k.extend_from_slice(&buf[..n]);
                if k.len() > cap * 2 {
                    let drop_to = k.len() - cap;
                    k.drain(..drop_to);
                }
            }
        })
    });
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code()),
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // After a kill a grandchild may hold the pipe open: wait for the reader only briefly then,
    // and keep what the tool printed so far (its last step says where it hung, RT-2153).
    if let Some(r) = reader {
        if code.is_some() {
            let _ = r.join();
        } else {
            let t = Instant::now();
            while !r.is_finished() && t.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let mut k = kept.lock().unwrap_or_else(|e| e.into_inner());
    if k.len() > cap {
        let drop_to = k.len() - cap;
        k.drain(..drop_to);
    }
    (code.flatten(), String::from_utf8_lossy(&k).into_owned())
}

impl ToolRunner for PowerShell {
    fn run(
        &self,
        script: &Path,
        args: &[String],
        vars: &BTreeMap<String, String>,
    ) -> (Option<i32>, String) {
        let mut p = Process::new("powershell");
        p.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .args(args)
        .envs(vars);
        let dry = args.iter().any(|a| a == "-DryRun");
        run_capped(
            p,
            if dry { DRY_RUN_TIMEOUT } else { TOOL_TIMEOUT },
            OUTPUT_CAP,
        )
    }
}

/// The outcome kept per module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// One of `dry_run_ok`, `done`, `failed`, `partial`.
    pub state: String,
    /// Whether it was a dry run.
    pub dry_run: bool,
    /// Counts reported by the tool (numbers only).
    pub counts: BTreeMap<String, u64>,
    /// A fixed sentence; on a tool failure (exit 2 to 6) the tool's own scrubbed error text
    /// follows it ([`tool_error`]), never other tool output.
    pub message: String,
    /// Unix seconds.
    pub at: u64,
    /// `false` when the status file could not be written (the answer still says the truth).
    pub status_saved: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What the tool printed: its last result line, `MM_MIGRATION_RESULT={"status": ..., "counts":
/// {...}}` (Migrate-Iis.ps1) or a bare `{"state": ..., "counts": {...}}`, reduced to a known
/// state and numeric counts (a yes/no count is 1/0). Everything else it printed is dropped.
pub fn summarize(stdout: &str) -> (Option<String>, BTreeMap<String, u64>) {
    let Some(v) = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find_map(|l| {
            l.strip_prefix(RESULT_PREFIX)
                .or_else(|| l.starts_with('{').then_some(l))
        })
        .and_then(|l| dl_json::parse(l).ok())
    else {
        return (None, BTreeMap::new());
    };
    // Migrate-Iis.ps1 says `status`: dry_run, ok, failed.
    let status = v.get("status").and_then(Value::as_str).map(|s| match s {
        "dry_run" => "dry_run_ok",
        "ok" => "done",
        other => other,
    });
    let state = v
        .get("state")
        .and_then(Value::as_str)
        .or(status)
        .filter(|s| STATES.contains(s))
        .map(str::to_string);
    let mut counts = BTreeMap::new();
    if let Some(map) = v.get("counts").and_then(Value::as_object) {
        for (k, n) in map.iter().take(MAX_COUNTS) {
            let clean = k.len() <= 64 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            let n = n.as_u64().or_else(|| n.as_bool().map(u64::from));
            if let (true, Some(n)) = (clean, n) {
                counts.insert(k.to_string(), n);
            }
        }
    }
    (state, counts)
}

/// The last `==> <step>` line the tool printed as a fixed word (never the tool's own text), so a
/// timeout says where the tool hung. `None` when it printed no step.
pub fn last_step(stdout: &str) -> Option<&'static str> {
    const STEPS: &[(&str, &str)] = &[
        ("Looking for the old IIS site", "finding_site"),
        ("Connecting to the database", "connecting_database"),
        ("Reading the old configuration", "reading_configuration"),
        ("Dry run", "dry_run_summary"),
        ("Sending to", "sending"),
        ("Done", "done"),
    ];
    let step = stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("==>"))?
        .trim();
    Some(
        STEPS
            .iter()
            .find(|(p, _)| step.starts_with(p))
            .map_or("unknown", |(_, w)| w),
    )
}

/// Writes `bytes` to `<data dir>/tools/Migrate-Iis.ps1` when the file is missing or differs
/// (temp file, then rename); `Ok(true)` when it was written, `Ok(false)` when it was equal.
pub fn install_tool(data_dir: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let tools = data_dir.join("tools");
    let script = tools.join(MIGRATE_IIS_NAME);
    if std::fs::read(&script).is_ok_and(|have| have == bytes) {
        return Ok(false);
    }
    std::fs::create_dir_all(&tools)?;
    let tmp = tools.join(format!("{MIGRATE_IIS_NAME}.tmp"));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, &script) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(true)
}

/// The meaning of a `Migrate-Iis.ps1 -NonInteractive` exit code (its `.NOTES`).
fn exit_meaning(code: i32) -> &'static str {
    match code {
        2 => "token or argument missing",
        3 => "old site folder not found",
        4 => "database not reachable",
        5 => "nothing to migrate",
        6 => "cloud refused or failed",
        _ => "failed",
    }
}

/// The tool's own `error` of its last result line, secrets scrubbed, one line, at most
/// 300 characters (`MAX_TOOL_ERROR`). Only for exit codes 2 to 6: those are the tool's own
/// sentences (`Stop-Migration`); exit 1 is any exception, whose text is not passed on.
pub fn tool_error(code: i32, stdout: &str) -> Option<String> {
    if !(2..=6).contains(&code) {
        return None;
    }
    let v = stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix(RESULT_PREFIX))
        .and_then(|l| dl_json::parse(l).ok())?;
    let text = v.get("error").and_then(Value::as_str)?;
    let one_line: String = dl_log::scrub(text)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TOOL_ERROR)
        .collect();
    let one_line = one_line.trim();
    (!one_line.is_empty()).then(|| one_line.to_string())
}

/// Finds the folder of an IIS site by name; tests fake it ([`iis_site_path`] on a machine).
pub type SiteResolver<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Runs the `arrival` migration ([`tool_args`]) and keeps the status.
pub fn run_arrival(
    data_dir: &Path,
    req: &Request,
    runner: &dyn ToolRunner,
    resolve: SiteResolver<'_>,
) -> Outcome {
    let script = data_dir.join("tools").join(MIGRATE_IIS_NAME);
    // A name no IIS site has (RT sends "MM-Arrival", the machine calls it "CheckInOnline"):
    // no -SitePath, the tool's Find-ArrivalSites picks the site or fails with exit 3.
    let site_path = if is_path(&req.site_ref) {
        Some(req.site_ref.clone())
    } else {
        resolve(&req.site_ref)
    };
    let installed = install_tool(data_dir, MIGRATE_IIS);
    let (state, counts, message) = if let Err(e) = installed {
        dl_log::error!("migrate tool not installed"; error = %e);
        (
            "failed".to_string(),
            BTreeMap::new(),
            format!(
                "the migration tool Migrate-Iis.ps1 is not installed: could not install it: {}",
                e.kind()
            ),
        )
    } else {
        let args = tool_args(req, site_path.as_deref());
        let (code, out) = runner.run(&script, &args, &tool_vars(&req.vars));
        let (state, counts) = summarize(&out);
        match code {
            None => {
                let msg = match (req.dry_run, last_step(&out)) {
                    (true, Some(s)) => format!("dry_run_timeout: no result from the migration tool within the 300 s dry-run limit; last step: {s}"),
                    (true, None) => "dry_run_timeout: no result from the migration tool (did not start, or ran past the 300 s dry-run limit); no step reached".to_string(),
                    (false, Some(s)) => format!("the migration tool timed out; last step: {s}"),
                    (false, None) => "the migration tool did not start or timed out".to_string(),
                };
                ("failed".to_string(), counts, msg)
            }
            Some(0) => (
                // The tool's word is bounded by the request: a dry run can only end
                // `dry_run_ok`, a real run `done` or `partial`.
                match (req.dry_run, state.as_deref()) {
                    (true, _) => "dry_run_ok",
                    (false, Some("partial")) => "partial",
                    (false, _) => "done",
                }
                .to_string(),
                counts,
                "the migration tool finished".to_string(),
            ),
            Some(n) => {
                let mut msg = format!(
                    "the migration tool reported a failure (exit {n}: {})",
                    exit_meaning(n)
                );
                if let Some(e) = tool_error(n, &out) {
                    msg.push_str(": ");
                    msg.push_str(&e);
                }
                ("failed".to_string(), counts, msg)
            }
        }
    };
    let mut outcome = Outcome {
        state,
        dry_run: req.dry_run,
        counts,
        message,
        at: now(),
        status_saved: true,
    };
    if let Err(e) = save(data_dir, &req.module, &outcome) {
        dl_log::error!("migrate status not saved"; error = %e);
        outcome.status_saved = false;
    }
    outcome
}

fn status_path(data_dir: &Path) -> PathBuf {
    data_dir.join("migrate-status.json")
}

fn to_value(o: &Outcome) -> Value {
    json!({"state": o.state, "dry_run": o.dry_run, "counts": o.counts, "message": o.message, "at": o.at, "status_saved": o.status_saved})
}

fn read_all(data_dir: &Path) -> Option<Value> {
    std::fs::read_to_string(status_path(data_dir))
        .ok()
        .and_then(|t| dl_json::parse(&t).ok())
}

fn save(data_dir: &Path, module: &str, o: &Outcome) -> std::io::Result<()> {
    let mut all = read_all(data_dir)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    all.insert(module, to_value(o));
    let tmp = data_dir.join("migrate-status.json.tmp");
    std::fs::write(&tmp, dl_json::to_string(&Value::Object(all)))?;
    std::fs::rename(&tmp, status_path(data_dir))
}

/// The answer of `migrate.status`: one entry per known module, `never_run` when nothing was
/// recorded. A `pda-sync` run is the module's own `legacy.export`: its result is that
/// command's answer and is not stored here, so it stays `never_run`.
pub fn status(data_dir: &Path) -> Value {
    let stored = read_all(data_dir);
    let mut out = Map::new();
    for m in MODULES {
        let v = stored
            .as_ref()
            .and_then(|s| s.get(m))
            .cloned()
            .unwrap_or_else(|| json!({"state": "never_run", "counts": {}}));
        out.insert(*m, v);
    }
    json!({"modules": Value::Object(out)})
}

/// The `sys` handler of `migrate.run`: `(ok, answer)`.
pub fn handle_run(
    data_dir: &Path,
    cmd: &Command,
    runner: &dyn ToolRunner,
    resolve: SiteResolver<'_>,
) -> (bool, String) {
    let req = match parse(&cmd.args) {
        Ok(r) => r,
        Err(e) => return (false, e),
    };
    if req.module != "arrival" {
        return (
            false,
            format!(
                "{RUN}: {} runs through its own legacy.export command",
                req.module
            ),
        );
    }
    let o = run_arrival(data_dir, &req, runner, resolve);
    (
        o.state != "failed",
        json!({"module": req.module, "result": to_value(&o)}).to_string(),
    )
}

#[cfg(test)]
#[path = "migrate_cmd_tests.rs"]
mod tests;
