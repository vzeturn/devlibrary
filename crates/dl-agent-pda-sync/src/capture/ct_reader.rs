//! Change Tracking reader (RT-1318 S9/S10, ADR 0011 D2): a 20 ms poll of
//! `CHANGE_TRACKING_CURRENT_VERSION()` and, once it moved, `CHANGETABLE(CHANGES ..)` of
//! each tracked table into the same row and tombstone batches the polling capture writes.
//!
//! The logic is pure over two ports: [`CtPort`] (the SQL side, [`ct_sql`](super::ct_sql))
//! and [`CtFallback`] (the existing full resync, `ct_resync`). Rules:
//! - With the flag off the reader issues no statement at all.
//! - A cycle reads the current version first and every table's changes up to it
//!   (`SYS_CHANGE_VERSION <= current`), so a change committed after the version was read is
//!   left for the next cycle and nothing falls between two cycles.
//! - The changes of a version range are read in pages of at most `page_rows` changes in
//!   version order (S10). A full page covers the versions before its last one: it commits
//!   the version just below that one with its batch, and the next page starts there. A
//!   crash re-reads only the page that was not committed, and the cloud's seq/row guards
//!   ack a re-sent row as a duplicate. A single version that changed more rows than a page
//!   holds is read whole (a version cannot be split).
//! - No stored version on a table polling already sent (its shadow has rows): the first
//!   enable. The current version becomes its baseline and nothing is sent again; with
//!   [`CaptureModes`] the table is polled once more after the baseline, which sends what
//!   changed between its last poll and the baseline, and only then leaves polling.
//! - No stored version on a table never sent, or a version older than
//!   `CHANGE_TRACKING_MIN_VALID_VERSION`: the table falls back to the full resync and its
//!   version becomes the current version read before the resync was asked for.
//! - A table is read by Change Tracking only when its catalog key is exactly its primary key
//!   (a delete carries only the primary key; it must name one wire row).
//! - A table whose read fails is reported in [`CtCycle::failed`] and, with
//!   [`CaptureModes`], goes back to polling until its retry; the other tables go on (S10).
//!   Only a cancelled context, a full local queue or a broken local store fail the cycle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::context::CaptureContext;
use super::engine::CaptureEngine;
use super::error::{CaptureError, ErrorKind, Result};
use super::governor::CycleDeadline;
use super::modes::{CaptureMode, CaptureModes, DEFAULT_RETRY_AFTER};
use super::open_ct_wake::OpenCtWake;
use super::plan::{CapturePlan, PlanTable};
use super::report::CaptureReport;
use super::source::VendorRow;
use crate::util::ctx::Ctx;
use crate::util::hop_clock::PassStamp;
use crate::util::stj::eq_ignore_case;

#[path = "ct_table.rs"]
mod table;

/// How often the current version is polled.
pub const CT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The longest wait after failed cycles (the back-off doubles from [`CT_POLL_INTERVAL`]).
pub const CT_MAX_BACKOFF: Duration = Duration::from_secs(5);

/// The capture cursor holding the last Change Tracking version committed for a table.
pub fn version_cursor(table: &str) -> String {
    format!("ct:{table}")
}

/// What a change did (`SYS_CHANGE_OPERATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtOp {
    /// `I`.
    Insert,
    /// `U`.
    Update,
    /// `D`.
    Delete,
}

/// One row of `CHANGETABLE(CHANGES ..)` joined to its table.
#[derive(Debug, Clone, PartialEq)]
pub struct CtChange {
    /// `SYS_CHANGE_VERSION`.
    pub version: i64,
    /// `SYS_CHANGE_OPERATION`.
    pub op: CtOp,
    /// The primary key columns as Change Tracking reports them.
    pub key: VendorRow,
    /// The current row (every read column); `None` for a delete, or when the row was
    /// deleted after the version range (its delete comes in a later cycle).
    pub row: Option<VendorRow>,
}

/// One page of the changes of one table in `(after, upto]`.
#[derive(Debug, Clone, PartialEq)]
pub struct CtQuery {
    /// The dbo table.
    pub table: String,
    /// Its primary key columns, in key order.
    pub key_columns: Vec<String>,
    /// Columns that must not be read.
    pub exclude_columns: Vec<String>,
    /// Character columns read as stored bytes.
    pub bytes_columns: Vec<String>,
    /// The version already committed (exclusive).
    pub after: i64,
    /// The current version the range was pinned to (inclusive).
    pub upto: i64,
    /// At most this many changes (`None`: all of them).
    pub limit: Option<usize>,
}

/// The SQL side of Change Tracking. SELECT only, every value parameterised.
pub trait CtPort: Send + Sync {
    /// `CHANGE_TRACKING_CURRENT_VERSION()`; `None` when the database does not track.
    fn current_version(&self, ctx: &Ctx) -> Result<Option<i64>>;

    /// `CHANGE_TRACKING_MIN_VALID_VERSION(OBJECT_ID('dbo.{table}'))`; `None` when the
    /// table is not tracked.
    fn min_valid_version(&self, table: &str, ctx: &Ctx) -> Result<Option<i64>>;

    /// The primary key columns of a table in key order (empty: no primary key).
    fn primary_key(&self, table: &str, ctx: &Ctx) -> Result<Vec<String>>;

    /// The changes of `q.table` after `q.after` up to `q.upto` in version order (then key
    /// order), at most `q.limit` of them.
    fn changes(&self, q: &CtQuery, ctx: &Ctx) -> Result<Vec<CtChange>>;
}

/// Why a table falls back to the full resync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtFallbackReason {
    /// No version was ever committed for the table.
    NoVersion,
    /// The committed version is older than the oldest Change Tracking still keeps.
    VersionTooOld {
        /// The committed version.
        stored: i64,
        /// `CHANGE_TRACKING_MIN_VALID_VERSION`.
        min_valid: i64,
    },
}

/// The existing full resync (a targeted stream resnapshot) of one table.
pub trait CtFallback: Send + Sync {
    /// Asks for the full resync of `table`; returns only once the request is durable, as
    /// the reader then commits the version it read before the call.
    fn resync(&self, table: &str, reason: CtFallbackReason, ctx: &Ctx) -> Result<()>;
}

/// What one cycle did.
#[derive(Debug, Default)]
pub struct CtCycle {
    /// `CHANGE_TRACKING_CURRENT_VERSION()` (none: the flag is off, or the database does not
    /// track).
    pub current_version: Option<i64>,
    /// The tables were looked at (the version moved, a page was left, or a retry was due).
    pub moved: bool,
    /// Tables whose changes were read up to the current version.
    pub read: Vec<String>,
    /// Tables still behind: paging stopped at the cycle deadline, the next cycle goes on.
    pub behind: Vec<String>,
    /// Pages read.
    pub pages: usize,
    /// Tables sent to the full resync.
    pub fallbacks: Vec<String>,
    /// Tables that took the current version as their baseline without a resync (the first
    /// enable on a table polling already sent).
    pub baselined: Vec<String>,
    /// Tables the database does not track.
    pub not_tracked: Vec<String>,
    /// Tables whose primary key is not their catalog key (never read by Change Tracking).
    pub ineligible: Vec<String>,
    /// Tables whose read failed; with [`CaptureModes`] they are polled until their retry.
    pub failed: Vec<(String, CaptureError)>,
    /// Tables whose capture mode changed in this cycle.
    pub mode_changes: Vec<(String, CaptureMode)>,
    /// Open checks the open-check wake named in this cycle (RT-1318 L1).
    pub woken: usize,
    /// Open-check tables the wake leaves out for the session: no primary key, or not
    /// tracked by the database (they stay polled only).
    pub wake_skipped: Vec<String>,
    /// Batches, rejected rows, table faults and notes.
    pub report: CaptureReport,
}

/// What [`CtReader::run`] tells its caller.
#[derive(Debug)]
pub enum CtEvent<'a> {
    /// A cycle finished.
    Cycle(&'a CtCycle),
    /// A table's read failed; it is polled until its retry.
    TableFailed {
        /// The table.
        table: &'a str,
        /// Why.
        error: &'a CaptureError,
    },
    /// A whole cycle failed, `failures` in a row; the next one waits longer.
    CycleFailed {
        /// Why.
        error: &'a CaptureError,
        /// Consecutive failed cycles.
        failures: u32,
    },
}

#[derive(Debug, Clone)]
enum Keys {
    Eligible(Vec<String>),
    Ineligible,
}

/// How one table's turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Missing,
    Current,
    Read,
    Behind,
    Resynced,
    Baselined,
    NotTracked,
    Ineligible,
}

#[derive(Default)]
struct Memory {
    last_seen: Option<i64>,
    keys: HashMap<String, Keys>,
}

/// The Change Tracking reader.
pub struct CtReader {
    enabled: bool,
    port: Arc<dyn CtPort>,
    fallback: Arc<dyn CtFallback>,
    tables: Vec<String>,
    idle_wait: Duration,
    memory: Mutex<Memory>,
    wake: Option<OpenCtWake>,
}

impl std::fmt::Debug for CtReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CtReader")
            .field("enabled", &self.enabled)
            .field("tables", &self.tables)
            .finish_non_exhaustive()
    }
}

/// How long to wait after a cycle that took `elapsed`, so cycles start every
/// [`CT_POLL_INTERVAL`] (a slow cycle is followed at once).
pub fn pace(elapsed: Duration) -> Duration {
    CT_POLL_INTERVAL.saturating_sub(elapsed)
}

/// The wait after `failures` failed cycles in a row: [`CT_POLL_INTERVAL`] doubled per
/// failure, at most [`CT_MAX_BACKOFF`].
pub fn back_off(failures: u32) -> Duration {
    CT_POLL_INTERVAL
        .saturating_mul(1u32 << failures.min(16))
        .min(CT_MAX_BACKOFF)
}

/// A failure no other table can avoid: the context ended, a local queue is full or the
/// local store broke. It ends the cycle; any other failure only skips its table.
pub fn fails_the_cycle(e: &CaptureError) -> bool {
    matches!(
        e.kind,
        ErrorKind::Cancelled | ErrorKind::LocalStore | ErrorKind::Backpressure(_)
    )
}

impl CtReader {
    /// A reader of `tables`; `enabled` is `capture.change_tracking`.
    pub fn new(
        enabled: bool,
        port: Arc<dyn CtPort>,
        fallback: Arc<dyn CtFallback>,
        tables: Vec<String>,
    ) -> CtReader {
        CtReader {
            enabled,
            port,
            fallback,
            tables,
            idle_wait: DEFAULT_RETRY_AFTER,
            memory: Mutex::new(Memory::default()),
            wake: None,
        }
    }

    /// Also wakes the open-check pass for the checks the open-check tables' changes name
    /// (`Agent:Capture:OpenCtWake`, RT-1318 L1); without it those tables are never asked.
    #[must_use]
    pub fn with_open_wake(mut self, wake: OpenCtWake) -> CtReader {
        self.wake = Some(wake);
        self
    }

    /// How long [`Self::run`] waits before it asks again a database that does not track
    /// (default [`DEFAULT_RETRY_AFTER`]).
    #[must_use]
    pub fn with_idle_wait(mut self, wait: Duration) -> CtReader {
        self.idle_wait = wait;
        self
    }

    /// Whether the flag is on.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The tables the reader reads.
    pub fn tables(&self) -> &[String] {
        &self.tables
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Polls every [`CT_POLL_INTERVAL`] until `ctx` ends and tells `on_event` (the
    /// caller logs) about every cycle and failure. A failed cycle is retried after
    /// [`back_off`]; a database that does not track is asked again after the idle wait.
    /// Returns at once with the flag off.
    pub fn run(&self, engine: &CaptureEngine, ctx: &Ctx, on_event: &mut dyn FnMut(CtEvent<'_>)) {
        if !self.enabled {
            return;
        }
        let mut failures = 0u32;
        while !ctx.is_done() {
            let started = Instant::now();
            let mut wait = None;
            match engine.run_change_tracking(self, ctx) {
                Ok(cycle) => {
                    failures = 0;
                    for (table, error) in &cycle.failed {
                        on_event(CtEvent::TableFailed { table, error });
                    }
                    on_event(CtEvent::Cycle(&cycle));
                    if cycle.current_version.is_none() {
                        wait = Some(self.idle_wait);
                    }
                }
                Err(e) => {
                    if e.is_cancelled() || ctx.is_done() {
                        return;
                    }
                    failures = failures.saturating_add(1);
                    on_event(CtEvent::CycleFailed {
                        error: &e,
                        failures,
                    });
                    wait = Some(back_off(failures));
                }
            }
            if !ctx.sleep(wait.unwrap_or_else(|| pace(started.elapsed()))) {
                return;
            }
        }
    }

    /// One cycle over the engine's context and plan. With `modes` the reader reads only
    /// the tables they let it, reports what it found to them and holds their gate while it
    /// reads; a cycle that fails sends every table back to polling until the retry.
    pub fn cycle(
        &self,
        cx: &CaptureContext,
        plan: &CapturePlan,
        modes: Option<&CaptureModes>,
        ctx: &Ctx,
    ) -> Result<CtCycle> {
        let mut out = CtCycle::default();
        if !self.enabled {
            return Ok(out);
        }
        match self.cycle_into(cx, plan, modes, &mut out, ctx) {
            Ok(()) => Ok(out),
            Err(e) => {
                if let Some(m) = modes
                    && !fails_the_cycle(&e)
                    && !ctx.is_done()
                {
                    m.fail_all(cx.clock.now());
                }
                Err(e)
            }
        }
    }

    fn cycle_into(
        &self,
        cx: &CaptureContext,
        plan: &CapturePlan,
        modes: Option<&CaptureModes>,
        out: &mut CtCycle,
        ctx: &Ctx,
    ) -> Result<()> {
        let Some(current) = self.port.current_version(ctx)? else {
            out.report
                .notes
                .push("change tracking is off on the database".to_owned());
            if let Some(m) = modes {
                let now = cx.clock.now();
                out.mode_changes
                    .extend(m.fail_all(now).into_iter().map(|t| (t, CaptureMode::Poll)));
            }
            return Ok(());
        };
        out.current_version = Some(current);
        if let Some(w) = &self.wake {
            // First: the wake is the latency path, the tables below can wait their turn.
            let o = w.poll(&*self.port, plan, current, ctx);
            out.woken = o.woken;
            out.wake_skipped.extend(o.no_pk);
            out.wake_skipped.extend(o.not_tracked);
            out.failed.extend(o.failed);
        }
        let now = cx.clock.now();
        let retry = modes.is_some_and(|m| m.retry_due(now));
        if self.memory().last_seen == Some(current) && !retry {
            return Ok(());
        }
        // RT-1318: the batches of this cycle carry the moment the move was seen as t_detected.
        let _pass = PassStamp::begin();
        let _gate = modes.map(CaptureModes::gate);
        let deadline = CycleDeadline::new(cx.options.budget.max_cycle_duration);
        out.moved = true;
        let mut caught_up = true;
        for name in &self.tables {
            if ctx.is_done() {
                return Err(CaptureError::cancelled());
            }
            if modes.is_some_and(|m| !m.readable(name, now)) {
                continue;
            }
            let Some(p) = plan.find(name) else {
                out.report.notes.push(format!(
                    "{name}: change tracking skipped, the table is not planned"
                ));
                continue;
            };
            let mut report = std::mem::take(&mut out.report);
            let mut outcome = None;
            let r = CaptureContext::guard_table(p, &mut report, ctx, |r| {
                outcome = Some(self.table(cx, p, current, &deadline, out, r, ctx)?);
                Ok(())
            });
            out.report = report;
            match r {
                Ok(_) => caught_up &= self.settle(p, outcome, modes, now, out),
                Err(e) if fails_the_cycle(&e) || ctx.is_done() => return Err(e),
                Err(e) => {
                    // With modes the failed table's retry is due by time; without, next cycle.
                    caught_up &= modes.is_some();
                    self.failed(p, e, modes, now, out);
                }
            }
        }
        if caught_up {
            self.memory().last_seen = Some(current);
        }
        Ok(())
    }

    /// Records how a table's turn ended; false when it is not caught up.
    fn settle(
        &self,
        p: &PlanTable,
        outcome: Option<Outcome>,
        modes: Option<&CaptureModes>,
        now: crate::config::time::Timestamp,
        out: &mut CtCycle,
    ) -> bool {
        let name = p.name().to_owned();
        let changed = match outcome {
            // A schema fault (in the report's table faults): polled until the retry.
            None => modes.and_then(|m| m.fail(&name, now)),
            Some(Outcome::Missing) => None,
            Some(Outcome::Current) => modes.and_then(|m| m.confirm(&name)),
            Some(Outcome::Read) => {
                out.read.push(name.clone());
                modes.and_then(|m| m.confirm(&name))
            }
            Some(Outcome::Behind) => {
                out.behind.push(name.clone());
                modes.and_then(|m| m.confirm(&name))
            }
            Some(Outcome::Resynced) => {
                out.fallbacks.push(name.clone());
                modes.and_then(|m| m.confirm(&name))
            }
            Some(Outcome::Baselined) => {
                out.baselined.push(name.clone());
                modes.and_then(|m| m.baseline(&name))
            }
            Some(Outcome::NotTracked) => {
                out.not_tracked.push(name.clone());
                modes.and_then(|m| m.fail(&name, now))
            }
            Some(Outcome::Ineligible) => {
                out.ineligible.push(name.clone());
                modes.and_then(|m| m.reject(&name))
            }
        };
        if let Some(mode) = changed {
            out.mode_changes.push((name, mode));
        }
        outcome != Some(Outcome::Behind)
    }

    fn failed(
        &self,
        p: &PlanTable,
        e: CaptureError,
        modes: Option<&CaptureModes>,
        now: crate::config::time::Timestamp,
        out: &mut CtCycle,
    ) {
        let name = p.name().to_owned();
        out.report.notes.push(format!(
            "{name}: change tracking failed, polled until the retry: {}",
            e.message
        ));
        if let Some(mode) = modes.and_then(|m| m.fail(&name, now)) {
            out.mode_changes.push((name.clone(), mode));
        }
        out.failed.push((name, e));
    }

    fn keys_of(&self, p: &PlanTable, ctx: &Ctx) -> Result<Keys> {
        let cache = p.name().to_uppercase();
        if let Some(k) = self.memory().keys.get(&cache) {
            return Ok(k.clone());
        }
        let pk = self.port.primary_key(p.name(), ctx)?;
        let catalog = p.table.keys();
        let same = !pk.is_empty()
            && pk.len() == catalog.len()
            && pk
                .iter()
                .all(|c| catalog.iter().any(|k| eq_ignore_case(k, c)))
            && !p.table.duplicate_rows_tolerated;
        let keys = if same {
            Keys::Eligible(pk)
        } else {
            Keys::Ineligible
        };
        self.memory().keys.insert(cache, keys.clone());
        Ok(keys)
    }
}

/// A stored version; text that is not a version is a corrupt state, not "no version".
fn parse_version(text: Option<&str>, cursor: &str) -> Result<Option<i64>> {
    match text {
        None => Ok(None),
        Some(t) => t.parse::<i64>().map(Some).map_err(|_| {
            CaptureError::format(format!(
                "capture cursor {cursor} holds '{t}', not a version"
            ))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_start_every_interval_and_a_slow_one_is_followed_at_once() {
        assert_eq!(pace(Duration::ZERO), CT_POLL_INTERVAL);
        assert_eq!(pace(Duration::from_millis(15)), Duration::from_millis(5));
        assert_eq!(pace(Duration::from_millis(80)), Duration::ZERO);
    }

    #[test]
    fn failed_cycles_back_off_up_to_the_cap() {
        assert_eq!(back_off(1), Duration::from_millis(40));
        assert_eq!(back_off(3), Duration::from_millis(160));
        assert_eq!(back_off(30), CT_MAX_BACKOFF);
    }

    #[test]
    fn only_local_failures_end_the_cycle() {
        assert!(fails_the_cycle(&CaptureError::cancelled()));
        assert!(fails_the_cycle(&CaptureError::local_store("disk")));
        assert!(fails_the_cycle(&CaptureError::backpressure(
            "OUTBOX_FULL",
            "full"
        )));
        assert!(!fails_the_cycle(&CaptureError::new(ErrorKind::Sql, "x")));
        assert!(!fails_the_cycle(&CaptureError::new(ErrorKind::Busy, "x")));
        assert!(!fails_the_cycle(&CaptureError::new(ErrorKind::Io, "x")));
    }

    #[test]
    fn a_stored_version_parses_or_fails_loudly() {
        assert_eq!(parse_version(None, "ct:T").unwrap(), None);
        assert_eq!(parse_version(Some("42"), "ct:T").unwrap(), Some(42));
        assert_eq!(
            parse_version(Some("x"), "ct:T").unwrap_err().kind,
            ErrorKind::Format
        );
    }
}
