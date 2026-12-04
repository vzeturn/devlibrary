//! Cadence and execution of the sender diagnostic: once soon after the module starts, then
//! every [`INTERVAL`], and at once when the hub asks (`diagnose_requested`), never closer than
//! [`REQUEST_GAP`]; a failed run is retried after [`RETRY_AFTER`]. It runs on its own thread so
//! a slow SQL Server or `schtasks` never delays collection.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dl_agent::supervisor::ModuleContext;
use dl_json::{Map, Value};
use dl_time::OffsetDateTime;

use super::sql::{Querier, collect_source};
use super::{MAX_REPORT_BYTES, Report, os};
use crate::agent_config::AgentConfig;
use crate::log::{self, V};
use crate::module::settings::Settings;
use crate::platform::Platform;
use crate::profile::PosItemName;
use crate::runner::heartbeat_version;
use crate::sql::Sql;

/// The gap between two successful scheduled runs.
pub const INTERVAL: Duration = Duration::from_secs(6 * 3600);
/// The wait after a failed run.
pub const RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
/// The least gap between two runs when the hub asks.
pub const REQUEST_GAP: Duration = Duration::from_secs(5 * 60);
/// One run's budget (collecting and sending).
pub const RUN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Per SQL statement.
const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Default)]
struct State {
    running: bool,
    last_ok: Option<Instant>,
    last_attempt: Option<Instant>,
}

impl State {
    /// Whether a run should start now.
    fn due(&self, requested: bool, now: Instant) -> bool {
        if self.running {
            return false;
        }
        let Some(attempt) = self.last_attempt else {
            return true;
        };
        let since = now.saturating_duration_since(attempt);
        if requested {
            return since >= REQUEST_GAP;
        }
        match self.last_ok {
            Some(ok) if ok >= attempt => now.saturating_duration_since(ok) >= INTERVAL,
            _ => since >= RETRY_AFTER, // the last run failed
        }
    }
}

/// Runs the diagnostic off the collection cycle and posts the report to the hub.
pub struct Diagnoser {
    hub: Platform,
    settings: Settings,
    ctx: ModuleContext,
    state: Mutex<State>,
}

impl Diagnoser {
    /// A diagnoser posting to `hub`, reading SQL the way `settings` say.
    pub fn new(hub: Platform, settings: Settings, ctx: ModuleContext) -> Arc<Diagnoser> {
        Arc::new(Diagnoser {
            hub,
            settings,
            ctx,
            state: Mutex::new(State::default()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish(&self, ok: bool) {
        let mut st = self.lock();
        st.running = false;
        if ok {
            st.last_ok = Some(Instant::now());
        }
    }

    /// Starts a run in the background when one is due. `requested` is the hub's
    /// `diagnose_requested` flag from the latest config.
    pub fn step(self: &Arc<Self>, requested: bool, cfg: &AgentConfig, pos: PosItemName) {
        {
            let mut st = self.lock();
            let now = Instant::now();
            if !st.due(requested, now) {
                return;
            }
            st.running = true;
            st.last_attempt = Some(now);
        }
        let (me, cfg) = (self.clone(), cfg.clone());
        let spawned = std::thread::Builder::new()
            .name("einvoice-diagnostic".into())
            .spawn(move || {
                // A panic in a section is logged and the run counts as failed (retried
                // later); the module keeps running.
                let ok = match catch_unwind(AssertUnwindSafe(|| me.run_once(&cfg, pos))) {
                    Ok(Ok(_)) => true,
                    Ok(Err(e)) => {
                        log::warn(
                            "sender diagnostic: cannot send the report; retrying later",
                            &[("error", V::S(&e))],
                        );
                        false
                    }
                    Err(_) => {
                        log::error("sender diagnostic: run panicked; retrying later", &[]);
                        false
                    }
                };
                me.finish(ok);
            });
        if let Err(e) = spawned {
            self.finish(false);
            log::warn(
                "sender diagnostic: cannot start its thread",
                &[("error", V::S(&e.to_string()))],
            );
        }
    }

    /// Runs the diagnostic now for a hub command (the cadence is not consulted; a run that is
    /// already going is refused) and returns what was sent.
    ///
    /// # Errors
    /// Another run is going, the report does not fit, or the hub refused it.
    pub fn run_now(&self, cfg: &AgentConfig, pos: PosItemName) -> Result<Value, String> {
        {
            let mut st = self.lock();
            if st.running {
                return Err("a sender diagnostic is already running".into());
            }
            st.running = true;
            st.last_attempt = Some(Instant::now());
        }
        let out = catch_unwind(AssertUnwindSafe(|| self.run_once(cfg, pos)))
            .unwrap_or_else(|_| Err("the diagnostic panicked".into()));
        self.finish(out.is_ok());
        out
    }

    /// Collects, encodes and sends one report.
    fn run_once(&self, cfg: &AgentConfig, pos: PosItemName) -> Result<Value, String> {
        let deadline = Instant::now() + RUN_TIMEOUT;
        let mut report = self.collect(cfg, pos, deadline);
        let body = report.encode(MAX_REPORT_BYTES)?;
        self.hub
            .post_diagnostics(&body, deadline)
            .map_err(|e| e.to_string())?;
        log::info(
            "sender diagnostic sent",
            &[
                ("bytes", V::I(i64::try_from(body.len()).unwrap_or(i64::MAX))),
                ("summary", V::S(&report.summary)),
            ],
        );
        let mut m = Map::new();
        m.insert("posted", true);
        m.insert("bytes", body.len() as u64);
        m.insert("summary", report.summary.as_str());
        m.insert("truncated", report.truncated);
        for (name, n) in [
            ("services", report.services.items.len()),
            ("scheduled_tasks", report.tasks.items.len()),
            ("processes", report.processes.items.len()),
            ("sql_agent_jobs", report.sql_jobs.items.len()),
            ("sql_sessions", report.sessions.items.len()),
            ("sql_config_values", report.config.items.len()),
        ] {
            m.insert(name, n as u64);
        }
        Ok(Value::Object(m))
    }

    /// Gathers the whole report. Each section records its own error and never stops the
    /// others.
    pub fn collect(&self, cfg: &AgentConfig, pos: PosItemName, deadline: Instant) -> Report {
        let started = Instant::now();
        let mut r = Report {
            collected_at: OffsetDateTime::now_utc().to_rfc3339(),
            ..Report::default()
        };
        let machine = crate::runner::device_name();
        r.host = os::host(&cfg.sql_dsn, &heartbeat_version(), &machine);
        os::collect_os(&mut r);
        match self.settings.open_sql(&self.ctx, cfg) {
            Err(e) => r.sql_servers.push(error_server("FO", &e)),
            Ok(mut sql) => {
                sql.set_pos_item_name(pos);
                collect_sql(&mut r, &sql, deadline);
            }
        }
        r.summary = r.make_summary();
        r.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        r
    }
}

fn error_server(source: &str, error: &str) -> Value {
    let mut m = Map::new();
    m.insert("source", source);
    m.insert("error", super::clean(error, super::MAX_STRING));
    Value::Object(m)
}

/// The SQL sections against the FO database and, when it is a different one, the POS database.
fn collect_sql(r: &mut Report, sql: &Sql, deadline: Instant) {
    let sources: &[(&str, &str)] = if sql.database("FO") == sql.database("POS") {
        &[("FO,POS", "FO")]
    } else {
        &[("FO", "FO"), ("POS", "POS")]
    };
    for (name, source) in sources {
        collect_source(
            r,
            &SqlQuerier {
                sql,
                source,
                deadline,
            },
            name,
        );
    }
}

/// [`Querier`] over the module's SQL connection, bounded by the run's deadline.
struct SqlQuerier<'a> {
    sql: &'a Sql,
    source: &'a str,
    deadline: Instant,
}

impl Querier for SqlQuerier<'_> {
    fn query(&self, query: &str, args: &[(&str, &str)]) -> Result<Vec<Vec<String>>, String> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the diagnostic's time budget is spent".into());
        }
        self.sql
            .query_text(self.source, query, args, left.min(QUERY_TIMEOUT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_is_due_at_once_then_every_interval() {
        let t0 = Instant::now();
        let mut st = State::default();
        assert!(st.due(false, t0));
        st.last_attempt = Some(t0);
        st.last_ok = Some(t0);
        assert!(!st.due(false, t0 + INTERVAL - Duration::from_secs(1)));
        assert!(st.due(false, t0 + INTERVAL));
    }

    #[test]
    fn a_failed_run_is_retried_after_thirty_minutes() {
        let t0 = Instant::now();
        let st = State {
            last_attempt: Some(t0),
            ..State::default()
        };
        assert!(!st.due(false, t0 + RETRY_AFTER - Duration::from_secs(1)));
        assert!(st.due(false, t0 + RETRY_AFTER));
    }

    #[test]
    fn a_hub_request_waits_five_minutes_since_the_last_attempt() {
        let t0 = Instant::now();
        let st = State {
            last_attempt: Some(t0),
            last_ok: Some(t0),
            ..State::default()
        };
        assert!(!st.due(true, t0 + REQUEST_GAP - Duration::from_secs(1)));
        assert!(st.due(true, t0 + REQUEST_GAP));
    }

    #[test]
    fn nothing_starts_while_a_run_is_going() {
        let st = State {
            running: true,
            ..State::default()
        };
        assert!(!st.due(true, Instant::now()));
    }
}
