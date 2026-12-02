//! `migrate.run` and `migrate.status` (RT-1932): the hub moves a legacy on-prem site to the
//! cloud one module at a time and follows the progress.
//!
//! - `migrate.run {module, site_ref, dry_run}`: for `arrival` the agent runs the module's own
//!   tool `<data dir>/tools/Migrate-Iis.ps1` (PowerShell, no shell string, one-line
//!   arguments) with the product's one-time code in the process variables (it travels in
//!   `commands.secret` and arrives as `args.env`, like `attach`, never in argv). For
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
        vars,
    })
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

/// PowerShell on the machine, no console input, killed after [`TOOL_TIMEOUT`].
pub struct PowerShell;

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
        .envs(vars)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let Ok(mut child) = p.spawn() else {
            return (None, String::new());
        };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < TOOL_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (None, String::new());
                }
            }
        }
        match child.wait_with_output() {
            Ok(o) => (
                o.status.code(),
                String::from_utf8_lossy(&o.stdout).into_owned(),
            ),
            Err(_) => (None, String::new()),
        }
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
    /// A fixed sentence, never tool output.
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

/// What the tool printed: its last JSON line `{"state": ..., "counts": {...}}`, reduced to a
/// known state and numeric counts. Everything else it printed is dropped.
pub fn summarize(stdout: &str) -> (Option<String>, BTreeMap<String, u64>) {
    let Some(v) = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with('{'))
        .and_then(|l| dl_json::parse(l).ok())
    else {
        return (None, BTreeMap::new());
    };
    let state = v
        .get("state")
        .and_then(Value::as_str)
        .filter(|s| STATES.contains(s))
        .map(str::to_string);
    let mut counts = BTreeMap::new();
    if let Some(map) = v.get("counts").and_then(Value::as_object) {
        for (k, n) in map.iter().take(MAX_COUNTS) {
            let clean = k.len() <= 64 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if let (true, Some(n)) = (clean, n.as_u64()) {
                counts.insert(k.to_string(), n);
            }
        }
    }
    (state, counts)
}

/// Runs the `arrival` migration (`Migrate-Iis.ps1 -Site <ref> [-DryRun]`) and keeps the status.
pub fn run_arrival(data_dir: &Path, req: &Request, runner: &dyn ToolRunner) -> Outcome {
    let script = data_dir.join("tools").join("Migrate-Iis.ps1");
    let (state, counts, message) = if script.is_file() {
        let mut args = vec!["-Site".to_string(), req.site_ref.clone()];
        if req.dry_run {
            args.push("-DryRun".into());
        }
        let (code, out) = runner.run(&script, &args, &req.vars);
        let (state, counts) = summarize(&out);
        match code {
            None => (
                "failed".to_string(),
                counts,
                "the migration tool did not start or timed out",
            ),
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
                "the migration tool finished",
            ),
            Some(_) => (
                "failed".to_string(),
                counts,
                "the migration tool reported a failure",
            ),
        }
    } else {
        (
            "failed".to_string(),
            BTreeMap::new(),
            "the migration tool Migrate-Iis.ps1 is not installed",
        )
    };
    let mut outcome = Outcome {
        state,
        dry_run: req.dry_run,
        counts,
        message: message.to_string(),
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
pub fn handle_run(data_dir: &Path, cmd: &Command, runner: &dyn ToolRunner) -> (bool, String) {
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
    let o = run_arrival(data_dir, &req, runner);
    (
        o.state != "failed",
        json!({"module": req.module, "result": to_value(&o)}).to_string(),
    )
}

#[cfg(test)]
#[path = "migrate_cmd_tests.rs"]
mod tests;
