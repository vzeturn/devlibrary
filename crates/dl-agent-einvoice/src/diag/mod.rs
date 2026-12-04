//! The read-only "who else sends e-invoices" diagnostic (RT-0437), a port of the Go agent's
//! `diag*.go`. Some hotels' SMILE PMS pushes drafts to the provider portal itself, next to
//! this agent, so every bill gets two drafts. The report lists the hotel-side services,
//! scheduled tasks, processes, SQL Agent jobs, database sessions and configuration values that
//! look like an e-invoice sender and goes to the hub (`POST /diagnostics`), where an operator
//! reads it (`GET .../admin/agent/diagnostics`).
//!
//! It only reads: no service control, no task change, no SQL write. Every string it collects
//! comes from the host and stays data: it is redacted, clipped and sent as JSON, never put into
//! a command or a query.
//!
//! The report keeps the Go agent's JSON shape (version 2) so the hub and its operator tools read
//! both agents alike. Not ported: the `sql_perf` section (RT-0926, plans and statistics of the
//! agent's own procedures), which the shape makes optional.

mod os;
mod redact;
mod run;
mod sql;
#[cfg(test)]
mod tests;

use dl_json::{Map, Value};

pub use os::{parse_processes_csv, parse_schtasks_csv, parse_services_csv, sql_host_local};
pub use redact::{clean, clip, redact};
pub use run::{Diagnoser, INTERVAL, REQUEST_GAP, RETRY_AFTER, RUN_TIMEOUT};

/// The shape of the report the hub stores.
pub const REPORT_VERSION: i64 = 2;

/// The whole encoded report stays under this many bytes (the hub keeps up to 1 MiB).
pub const MAX_REPORT_BYTES: usize = 512 << 10;
/// Longest free-text value.
pub const MAX_STRING: usize = 500;
/// Longest config value.
pub const MAX_VALUE: usize = 300;
/// Suspects named in the summary.
pub const MAX_SUMMARY: usize = 20;

/// The names a sender component tends to carry (SMILE, the e-invoice providers and the
/// Vietnamese words for e-invoice). "fast" is matched as a whole word only, so "breakfast" does
/// not match.
pub const PATTERNS: [&str; 14] = [
    "smile",
    "hddt",
    "einvoice",
    "e-invoice",
    "invoice",
    "vnpt",
    "hoadon",
    "hoa don",
    "minvoice",
    "viettel",
    "misa",
    "bkav",
    "softdreams",
    "easyinvoice",
];

/// Names that mark the strongest suspects: they speak of the provider or of e-invoicing itself
/// rather than of SMILE in general.
const SUSPECT_WORDS: [&str; 5] = ["vnpt", "invoice", "hddt", "hoadon", "hoa don"];

/// Whether any of `fields` carries a sender pattern.
pub fn matches(fields: &[&str]) -> bool {
    fields.iter().any(|f| {
        let low = f.to_ascii_lowercase();
        PATTERNS.iter().any(|p| low.contains(p)) || has_fast_word(&low)
    })
}

/// `fast` standing alone (not inside "breakfast" or "fast2").
fn has_fast_word(low: &str) -> bool {
    let b = low.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(u8::is_ascii_alphanumeric);
    low.match_indices("fast")
        .any(|(i, _)| (i == 0 || !word(i - 1)) && !word(i + 4))
}

/// Whether any of `fields` names the provider or e-invoicing itself.
pub fn suspect(fields: &[&str]) -> bool {
    fields.iter().any(|f| {
        let low = f.to_ascii_lowercase();
        SUSPECT_WORDS.iter().any(|w| low.contains(w))
    })
}

/// One independent part of the report. `error` records why the section could not run (or ran
/// only in part); the other sections still run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section {
    /// Why the section is incomplete ("" = it ran).
    pub error: String,
    /// Items were cut to fit.
    pub truncated: bool,
    /// The section's rows (JSON objects).
    pub items: Vec<Value>,
}

impl Section {
    /// Keeps at most `max` items, marking the cut.
    pub fn cap(&mut self, max: usize) {
        if self.items.len() > max {
            self.items.truncate(max);
            self.truncated = true;
        }
    }

    /// Appends `next` to the error text, `; `-separated.
    pub fn add_error(&mut self, next: &str) {
        let next = clip(next, 1000);
        if self.error.is_empty() {
            self.error = next;
        } else {
            self.error = format!("{}; {next}", self.error);
        }
    }

    fn halve(&mut self) {
        self.items.truncate(self.items.len() / 2);
        self.truncated = true;
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        if !self.error.is_empty() {
            m.insert("error", self.error.as_str());
        }
        if self.truncated {
            m.insert("truncated", true);
        }
        m.insert("items", Value::Array(self.items.clone()));
        Value::Object(m)
    }
}

/// The whole diagnostic, as sent to the hub.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// RFC 3339, UTC.
    pub collected_at: String,
    /// How long collecting took.
    pub duration_ms: u64,
    /// The machine (a JSON object, see [`os::host`]).
    pub host: Value,
    /// Windows services that match a sender pattern.
    pub services: Section,
    /// Scheduled tasks that match.
    pub tasks: Section,
    /// Running processes that match, or run from a "smile" folder.
    pub processes: Section,
    /// What the agent's login sees of each SQL Server.
    pub sql_servers: Vec<Value>,
    /// SQL Agent job steps that match.
    pub sql_jobs: Section,
    /// User sessions on the SMILE database.
    pub sessions: Section,
    /// URL-looking values of small configuration tables.
    pub config: Section,
    /// The strongest suspects in one line.
    pub summary: String,
    /// Something was cut to fit [`MAX_REPORT_BYTES`].
    pub truncated: bool,
}

/// A string field of a JSON object ("" when absent).
pub(crate) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

impl Report {
    /// The strongest suspects in one line (at most [`MAX_SUMMARY`]).
    pub fn make_summary(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut add = |s: String| {
            if out.len() < MAX_SUMMARY {
                out.push(s);
            }
        };
        for s in &self.services.items {
            let (n, d, b) = (
                text(s, "name"),
                text(s, "display_name"),
                text(s, "binary_path"),
            );
            if suspect(&[n, d, b]) {
                add(format!(
                    "service {n} ({}, {}): {b}",
                    text(s, "state"),
                    text(s, "start_type")
                ));
            }
        }
        for t in &self.tasks.items {
            let (n, run, raw) = (text(t, "task_name"), text(t, "task_to_run"), text(t, "raw"));
            if suspect(&[n, run, raw]) {
                add(format!("task {n} ({}): {run}", text(t, "status")));
            }
        }
        for j in &self.sql_jobs.items {
            let (n, step, cmd) = (
                text(j, "job_name"),
                text(j, "step_name"),
                text(j, "command"),
            );
            if suspect(&[n, step, cmd]) {
                add(format!(
                    "sql job {n} / {step} (enabled={}, {})",
                    text(j, "enabled"),
                    text(j, "source")
                ));
            }
        }
        for p in &self.processes.items {
            let (img, path) = (text(p, "image"), text(p, "path"));
            if suspect(&[img, path]) {
                let pid = p.get("pid").and_then(Value::as_u64).unwrap_or(0);
                add(format!("process {img} pid {pid} {path}"));
            }
        }
        for s in &self.sessions.items {
            let (host, prog) = (text(s, "host"), text(s, "program"));
            if suspect(&[prog, host]) {
                add(format!(
                    "sql session {host} / {prog} ({} x{})",
                    text(s, "source"),
                    text(s, "count")
                ));
            }
        }
        for c in &self.config.items {
            if suspect(&[text(c, "value")]) {
                add(format!(
                    "config {}.{} = {}",
                    text(c, "table"),
                    text(c, "column"),
                    text(c, "value")
                ));
            }
        }
        if out.is_empty() {
            "no component matching vnpt/invoice/hddt/hoadon found".to_owned()
        } else {
            out.join("; ")
        }
    }

    /// The report as the hub stores it.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("version", REPORT_VERSION);
        m.insert("collected_at", self.collected_at.as_str());
        m.insert("duration_ms", self.duration_ms);
        m.insert("host", self.host.clone());
        m.insert("services", self.services.to_json());
        m.insert("scheduled_tasks", self.tasks.to_json());
        m.insert("processes", self.processes.to_json());
        m.insert("sql_servers", Value::Array(self.sql_servers.clone()));
        m.insert("sql_agent_jobs", self.sql_jobs.to_json());
        m.insert("sql_sessions", self.sessions.to_json());
        m.insert("sql_config_values", self.config.to_json());
        m.insert("summary", self.summary.as_str());
        if self.truncated {
            m.insert("truncated", true);
        }
        Value::Object(m)
    }

    /// Encodes the report, halving the longest item list until the JSON fits in `max` bytes.
    /// Sections cut this way are marked truncated.
    ///
    /// # Errors
    /// The report does not fit even with every list emptied.
    pub fn encode(&mut self, max: usize) -> Result<String, String> {
        for _ in 0..64 {
            let body = dl_json::to_string(&self.to_json());
            if body.len() <= max {
                return Ok(body);
            }
            self.truncated = true;
            if !self.halve_longest() {
                self.summary = clip(&self.summary, 1024);
                let body = dl_json::to_string(&self.to_json());
                if body.len() <= max {
                    return Ok(body);
                }
                return Err(format!(
                    "diagnostics: report still {} bytes with every list emptied",
                    body.len()
                ));
            }
        }
        Err(format!("diagnostics: report does not fit in {max} bytes"))
    }

    /// Halves the longest item list; false when all are empty.
    fn halve_longest(&mut self) -> bool {
        let lists = [
            &mut self.services,
            &mut self.tasks,
            &mut self.processes,
            &mut self.sql_jobs,
            &mut self.sessions,
            &mut self.config,
        ];
        let Some(longest) = lists.into_iter().max_by_key(|s| s.items.len()) else {
            return false;
        };
        if longest.items.is_empty() {
            return false;
        }
        longest.halve();
        true
    }
}
