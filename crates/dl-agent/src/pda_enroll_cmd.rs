//! `pda.enroll` (RT-2172): the hub enrols this machine's `pda-sync` module with the PDA cloud,
//! with nobody at the site. Contract `pda-enroll/1`, fixture `docs/contracts/pda-enroll.json`.
//!
//! - Arguments `{url, dry_run, sql_admin_saved, env}`: the tenant's PDA cloud address
//!   (`https://`, one line), whether only the preflight runs (a missing `dry_run` means a dry
//!   run: a real enrolment must be asked for), and whether the SQL login dl-agent saved in
//!   `sql.json` is the SQL administrator (default: the service account, then the SMILE default
//!   login, as `pda-enroll` tries them). The one-time code arrives once in `env` under
//!   [`CODE_VAR`] (the hub keeps it in the command secret, never in the arguments); the tool
//!   gets it in that variable only for a real run (a dry run never redeems it).
//! - The agent runs the module's own enrol tool through the remote attach hook
//!   (`dl-agent pda-enroll --data <dir> --url <url> [--dry-run] [--sql-admin-saved]`), so the
//!   preflight (`SQL_WINDOWS_AUTH_ONLY`, `SQL_SERVER_TOO_OLD`, clock skew, ...) and the
//!   enrolment are exactly the console verb's.
//! - The answer is `{module, result: {state, dry_run, codes}}`: a state word and error codes
//!   only, never the tool's text (instance names, messages) and never the code.

use std::collections::BTreeMap;
use std::fmt;

use dl_json::{Value, json};

/// The command kind.
pub const KIND: &str = "pda.enroll";
/// The module the command enrols.
pub const MODULE: &str = "pda-sync";
/// The module's enrol tool.
pub const TOOL: &str = "pda-enroll";
/// The variable the tool reads the one-time code from.
pub const CODE_VAR: &str = "DL_AGENT_PDA_CODE";
/// The states of an answer.
pub const STATES: &[&str] = &["enrolled", "preflight_ok", "preflight_failed", "failed"];
/// The code of a failure the tool did not name.
pub const ENROLL_FAILED: &str = "ENROLL_FAILED";
/// The code of arguments the agent refused.
pub const BAD_ARGUMENTS: &str = "BAD_ARGUMENTS";
/// The tool's verdict when the dry run found nothing blocking.
pub const PREFLIGHT_OK: &str = "PREFLIGHT OK";
/// The tool's verdict prefix when the dry run found something blocking.
pub const PREFLIGHT_FAILED: &str = "PREFLIGHT FAILED:";
/// The tool's line after a real enrolment.
pub const ENROLLED: &str = "Enrolled as agent ";
const MAX_CODES: usize = 16;

/// One checked `pda.enroll`.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// The tenant's PDA cloud address.
    pub url: String,
    /// Whether only the preflight runs.
    pub dry_run: bool,
    /// Whether the SQL login saved in `sql.json` is the SQL administrator.
    pub sql_admin_saved: bool,
    code: Option<String>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("url", &self.url)
            .field("dry_run", &self.dry_run)
            .field("sql_admin_saved", &self.sql_admin_saved)
            .field("has_code", &self.has_code())
            .finish()
    }
}

impl Request {
    /// Whether a one-time code came with the command.
    pub fn has_code(&self) -> bool {
        self.code.is_some()
    }

    /// The tool's arguments after `--data <dir>`.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec!["--url".to_string(), self.url.clone()];
        if self.dry_run {
            argv.push("--dry-run".into());
        }
        if self.sql_admin_saved {
            argv.push("--sql-admin-saved".into());
        }
        argv
    }

    /// The tool's variables: the code for a real run, nothing for a dry run.
    pub fn tool_vars(&self) -> BTreeMap<String, String> {
        match (&self.code, self.dry_run) {
            (Some(code), false) => BTreeMap::from([(CODE_VAR.to_string(), code.clone())]),
            _ => BTreeMap::new(),
        }
    }

    /// The arguments of the remote attach hook that runs the tool.
    pub fn attach_args(&self) -> Value {
        let mut vars = dl_json::Map::new();
        for (k, v) in self.tool_vars() {
            vars.insert(k, v);
        }
        json!({"module": MODULE, "tool": TOOL, "argv": self.argv(), "env": Value::Object(vars)})
    }
}

fn flag(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{KIND}: {key} must be true or false")),
    }
}

/// The address check: one `https://` address (or `http://localhost`), no spaces, at most 300.
pub fn url_ok(u: &str) -> bool {
    let scheme = u.starts_with("https://")
        || u.starts_with("http://localhost")
        || u.starts_with("http://127.0.0.1");
    scheme && u.len() <= 300 && !u.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Checks the arguments; the error never repeats a value.
pub fn parse(args: &Value) -> Result<Request, String> {
    let url = args.get("url").and_then(Value::as_str).unwrap_or("");
    if !url_ok(url) {
        return Err(format!(
            "{KIND}: url must be one https:// address (or http://localhost)"
        ));
    }
    let dry_run = flag(args, "dry_run", true)?;
    let sql_admin_saved = flag(args, "sql_admin_saved", false)?;
    let mut code = None;
    match args.get("env") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (k, v) in map.iter() {
                if k != CODE_VAR {
                    return Err(format!("{KIND}: only {CODE_VAR} may be set"));
                }
                let v = v.as_str().unwrap_or("");
                if v.trim().is_empty()
                    || v.len() > 4096
                    || v.chars().any(|c| c == '\0' || c == '\r' || c == '\n')
                {
                    return Err(format!("{KIND}: {CODE_VAR} must be one line of text"));
                }
                code = Some(v.to_string());
            }
        }
        Some(_) => return Err(format!("{KIND}: env is not an object")),
    }
    if !dry_run && code.is_none() {
        return Err(format!("{KIND}: a real run needs {CODE_VAR}"));
    }
    Ok(Request {
        url: url.to_string(),
        dry_run,
        sql_admin_saved,
        code,
    })
}

/// An error code: `A-Z` first, then `A-Z`, `0-9`, `_`, 3 to 64 characters.
pub fn is_code(s: &str) -> bool {
    let mut chars = s.chars();
    (3..=64).contains(&s.len())
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// What the tool's output says, reduced to a state and its codes. Refusals are the tool's
/// `[CODE] message` lines (not indented; the indented ones are preflight findings, warnings
/// included); a dry run's verdict is its `PREFLIGHT ...` line. `hidden` (the one-time code)
/// is never kept as a code.
pub fn summarize(
    dry_run: bool,
    exit_ok: bool,
    output: &str,
    hidden: Option<&str>,
) -> (&'static str, Vec<String>) {
    let (mut enrolled, mut preflight_ok) = (false, false);
    let mut failed_line: Option<Vec<String>> = None;
    let mut refusals = Vec::new();
    for line in output.lines() {
        let t = line.trim();
        if t == PREFLIGHT_OK {
            preflight_ok = true;
        } else if let Some(rest) = t.strip_prefix(PREFLIGHT_FAILED) {
            failed_line = Some(rest.split(',').map(|c| c.trim().to_string()).collect());
        } else if t.starts_with(ENROLLED) {
            enrolled = true;
        } else if let Some((code, _)) = line.strip_prefix('[').and_then(|r| r.split_once(']')) {
            refusals.push(code.to_string());
        }
    }
    let keep = |codes: Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in codes {
            if is_code(&c)
                && Some(c.as_str()) != hidden
                && !out.contains(&c)
                && out.len() < MAX_CODES
            {
                out.push(c);
            }
        }
        out
    };
    if exit_ok && !dry_run && enrolled {
        return ("enrolled", Vec::new());
    }
    if exit_ok && dry_run && preflight_ok {
        return ("preflight_ok", Vec::new());
    }
    if let Some(codes) = failed_line.map(keep).filter(|c| !c.is_empty()) {
        return ("preflight_failed", codes);
    }
    let codes = keep(refusals);
    if codes.is_empty() {
        ("failed", vec![ENROLL_FAILED.to_string()])
    } else {
        ("failed", codes)
    }
}

/// The answer: `{module, result: {state, dry_run, codes}}`, plus the refusal of the arguments.
fn answer(dry_run: bool, state: &str, codes: &[String], refused: Option<&str>) -> String {
    let mut v = json!({
        "module": MODULE,
        "result": {"state": state, "dry_run": dry_run, "codes": codes},
    });
    if let (Some(why), Value::Object(map)) = (refused, &mut v) {
        map.insert("error", why);
    }
    v.to_string()
}

/// Runs the command through `attach` (the remote attach hook: `args -> (ok, output)`);
/// returns whether it enrolled (or the dry run passed) and the answer.
pub fn handle(args: &Value, attach: &dyn Fn(&Value) -> (bool, String)) -> (bool, String) {
    let req = match parse(args) {
        Ok(r) => r,
        Err(why) => {
            let dry_run = flag(args, "dry_run", true).unwrap_or(true);
            let codes = [BAD_ARGUMENTS.to_string()];
            return (false, answer(dry_run, "failed", &codes, Some(&why)));
        }
    };
    let (exit_ok, output) = attach(&req.attach_args());
    let (state, codes) = summarize(req.dry_run, exit_ok, &output, req.code.as_deref());
    dl_log::info!("pda.enroll finished"; state = state, dry_run = req.dry_run, codes = codes.join(","));
    let ok = state == "enrolled" || state == "preflight_ok";
    (ok, answer(req.dry_run, state, &codes, None))
}

#[cfg(test)]
#[path = "pda_enroll_cmd_tests.rs"]
mod tests;
