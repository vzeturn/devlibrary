//! Change Tracking as a wake signal for the open checks (RT-1318 S28, gap analysis lever 1).
//!
//! The open-check tables (`Tmp*`) stay out of the Change Tracking reader: the `$open`
//! shadow, its miss counters and the polling job remain the source of truth, and the gate of
//! [`super::modes`] is never involved. This watcher only polls
//! `CHANGE_TRACKING_CURRENT_VERSION()` every 20 ms
//! ([`CT_POLL_INTERVAL`](super::ct_reader::CT_POLL_INTERVAL)) on its own connection and,
//! once it moved, reads which keys of the tracked open-check tables changed. It sends no
//! batch and commits no state: it hands the changed checks to an [`OpenWakeTarget`] (the
//! scheduler), which runs an immediate pass over just those checks, so a change waits for
//! the next 20 ms poll instead of the open job's next signature pass.
//!
//! Rules:
//! - A table is watched only when the database tracks it and it has a primary key; it
//!   starts at the version current when it was confirmed (older changes are the polling
//!   pass's). Anything else, and a table whose read failed, stays polled only and is
//!   checked again after the retry wait.
//! - A change names its check by the check column of its primary key, else of the current
//!   row. A change that names no check (a deleted line whose key lacks the check column),
//!   more than [`WAKE_MAX_CHANGES`] changes, a version older than the oldest kept, or a
//!   failed read wake the whole open-check job instead.
//! - With the database not tracking, every table is polled only and the database is asked
//!   again after the retry wait.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::ct_reader::{CtPort, CtQuery, back_off, fails_the_cycle, pace};
use super::error::{CaptureError, Result};
use super::plan::PlanTable;
use super::source::{VendorRow, column};
use super::util::invariant_string;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

/// More changes than this in one cycle wake the whole open-check job instead.
pub const WAKE_MAX_CHANGES: usize = 500;

/// A watched table whose last read is older than this checks its minimum valid version
/// before it reads again.
pub const MIN_VALID_CHECK_AFTER: Duration = Duration::from_secs(60);

/// Why an open-check table is polled only.
pub const NOT_TRACKED: &str = "not tracked";
/// See [`NOT_TRACKED`].
pub const NO_PRIMARY_KEY: &str = "no primary key";
/// See [`NOT_TRACKED`].
pub const READ_FAILED: &str = "read failed";
/// See [`NOT_TRACKED`].
pub const DATABASE_OFF: &str = "change tracking is off on the database";

/// One open-check table as the watcher reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeTable {
    /// The dbo table.
    pub name: String,
    /// The column naming its check (`CheckNo`).
    pub check_column: String,
    /// Columns that must not be read.
    pub exclude: Vec<String>,
    /// Character columns read as stored bytes.
    pub bytes: Vec<String>,
}

impl WakeTable {
    /// The watcher's view of the planned open-check tables.
    pub fn of(open: &[PlanTable]) -> Vec<WakeTable> {
        open.iter()
            .map(|p| WakeTable {
                name: p.name().to_owned(),
                check_column: p
                    .check_column
                    .clone()
                    .unwrap_or_else(|| "CheckNo".to_owned()),
                exclude: p.exclude.clone(),
                bytes: p.bytes.clone(),
            })
            .collect()
    }
}

/// What gets woken: the scheduler.
pub trait OpenWakeTarget: Send + Sync {
    /// Runs a pass over just `checks` (key text, `CheckNo` value) soon; `seen` is the
    /// stamp of the moment the version moved.
    fn wake_checks(&self, checks: Vec<(String, RawValue)>, seen: Option<i64>);
    /// Makes the whole open-check job due now.
    fn wake_all(&self);
}

/// What one cycle found.
#[derive(Debug, Default)]
pub struct WakeCycle {
    /// `CHANGE_TRACKING_CURRENT_VERSION()`; `None` when the database does not track.
    pub current_version: Option<i64>,
    /// The checks that changed, key text and value, each once.
    pub checks: Vec<(String, RawValue)>,
    /// The whole open-check job must run (see the module rules).
    pub whole_pass: bool,
    /// When the version move was seen (hop stamp).
    pub seen: Option<i64>,
    /// Tables that started being watched in this cycle.
    pub watched: Vec<String>,
    /// Tables that went to polling only in this cycle, with why.
    pub polled: Vec<(String, &'static str)>,
    /// Tables whose read failed (also in [`Self::polled`]).
    pub failed: Vec<(String, CaptureError)>,
}

/// What [`OpenCtWake::run`] tells its caller.
#[derive(Debug)]
pub enum WakeEvent<'a> {
    /// A cycle finished.
    Cycle(&'a WakeCycle),
    /// A whole cycle failed, `failures` in a row; the next one waits longer.
    CycleFailed {
        /// Why.
        error: &'a CaptureError,
        /// Consecutive failed cycles.
        failures: u32,
    },
}

#[derive(Debug, Clone)]
enum State {
    /// Never confirmed: checked in the next cycle.
    Unknown,
    /// Read from `after` on.
    Watched {
        key_columns: Vec<String>,
        after: i64,
        read_at: Instant,
    },
    /// Polled only until `retry_at`.
    Polled { retry_at: Instant },
}

/// The watcher.
pub struct OpenCtWake {
    port: Arc<dyn CtPort>,
    tables: Vec<WakeTable>,
    retry_after: Duration,
    states: Mutex<Vec<State>>,
    /// The watched table whose turn to be read comes first in the next cycle.
    next: Mutex<usize>,
}

impl std::fmt::Debug for OpenCtWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenCtWake")
            .field("tables", &self.tables)
            .finish_non_exhaustive()
    }
}

impl OpenCtWake {
    /// A watcher of `tables` over `port`; a table polled only is checked again after
    /// `retry_after`.
    pub fn new(port: Arc<dyn CtPort>, tables: Vec<WakeTable>, retry_after: Duration) -> OpenCtWake {
        let states = Mutex::new(vec![State::Unknown; tables.len()]);
        OpenCtWake {
            port,
            tables,
            retry_after,
            states,
            next: Mutex::new(0),
        }
    }

    /// The tables it may watch.
    pub fn tables(&self) -> &[WakeTable] {
        &self.tables
    }

    /// The tables watched now.
    pub fn watched(&self) -> Vec<String> {
        self.states()
            .iter()
            .zip(&self.tables)
            .filter(|(s, _)| matches!(s, State::Watched { .. }))
            .map(|(_, t)| t.name.clone())
            .collect()
    }

    fn states(&self) -> MutexGuard<'_, Vec<State>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Polls every [`CT_POLL_INTERVAL`](super::ct_reader::CT_POLL_INTERVAL) until `ctx`
    /// ends, waking `target`, and tells `on_event` (the caller logs) about every cycle and
    /// failure.
    pub fn run(
        &self,
        target: &dyn OpenWakeTarget,
        ctx: &Ctx,
        on_event: &mut dyn FnMut(WakeEvent<'_>),
    ) {
        let mut failures = 0u32;
        while !ctx.is_done() {
            let started = Instant::now();
            let mut wait = None;
            match self.cycle(ctx) {
                Ok(cycle) => {
                    failures = 0;
                    Self::wake(&cycle, target);
                    on_event(WakeEvent::Cycle(&cycle));
                    // Nothing to watch (the database or no table tracks): ask again later.
                    if cycle.current_version.is_none() || self.watched().is_empty() {
                        wait = Some(self.retry_after);
                    }
                }
                Err(e) => {
                    if e.is_cancelled() || ctx.is_done() {
                        return;
                    }
                    failures = failures.saturating_add(1);
                    on_event(WakeEvent::CycleFailed {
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

    /// Hands what `cycle` found to `target`.
    pub fn wake(cycle: &WakeCycle, target: &dyn OpenWakeTarget) {
        if !cycle.checks.is_empty() {
            target.wake_checks(cycle.checks.clone(), cycle.seen);
        }
        if cycle.whole_pass {
            target.wake_all();
        }
    }

    /// One cycle. Fails only when the current version cannot be read or the context ended;
    /// a table's failure only puts that table on polling. At most one watched table is read
    /// per cycle, round-robin, so a moved version costs one `CHANGETABLE` statement per
    /// poll; a table still behind is read in a later cycle up to the version current then.
    pub fn cycle(&self, ctx: &Ctx) -> Result<WakeCycle> {
        let mut out = WakeCycle::default();
        let now = Instant::now();
        let Some(current) = self.port.current_version(ctx)? else {
            let mut states = self.states();
            for (s, t) in states.iter_mut().zip(&self.tables) {
                if !matches!(s, State::Polled { .. }) {
                    out.polled.push((t.name.clone(), DATABASE_OFF));
                }
                *s = State::Polled {
                    retry_at: now + self.retry_after,
                };
            }
            return Ok(out);
        };
        out.current_version = Some(current);
        out.seen = hop_clock::now_field();
        let mut keys: HashSet<String> = HashSet::new();
        let n = self.tables.len();
        let start = *lock(&self.next) % n.max(1);
        let mut read = false;
        for i in (0..n).map(|k| (start + k) % n) {
            if ctx.is_done() {
                return Err(CaptureError::cancelled());
            }
            let state = self.states()[i].clone();
            if matches!(state, State::Watched { after, .. } if after < current) {
                if read {
                    continue;
                }
                read = true;
                *lock(&self.next) = (i + 1) % n;
            }
            let next = match self.turn(i, state, current, now, &mut keys, &mut out, ctx) {
                Ok(next) => next,
                Err(e) if fails_the_cycle(&e) || ctx.is_done() => return Err(e),
                Err(e) => {
                    let name = self.tables[i].name.clone();
                    out.polled.push((name.clone(), READ_FAILED));
                    out.failed.push((name, e));
                    // What changed is unknown: the regular pass looks now.
                    out.whole_pass = true;
                    State::Polled {
                        retry_at: now + self.retry_after,
                    }
                }
            };
            self.states()[i] = next;
        }
        Ok(out)
    }

    /// One table's turn; returns its next state.
    #[allow(clippy::too_many_arguments)]
    fn turn(
        &self,
        i: usize,
        state: State,
        current: i64,
        now: Instant,
        keys: &mut HashSet<String>,
        out: &mut WakeCycle,
        ctx: &Ctx,
    ) -> Result<State> {
        let t = &self.tables[i];
        let polled = |reason: &'static str, out: &mut WakeCycle| {
            out.polled.push((t.name.clone(), reason));
            State::Polled {
                retry_at: now + self.retry_after,
            }
        };
        let (key_columns, after, read_at) = match state {
            State::Polled { retry_at } if now < retry_at => return Ok(state),
            State::Unknown | State::Polled { .. } => {
                if self.port.min_valid_version(&t.name, ctx)?.is_none() {
                    return Ok(polled(NOT_TRACKED, out));
                }
                let key_columns = self.port.primary_key(&t.name, ctx)?;
                if key_columns.is_empty() {
                    return Ok(polled(NO_PRIMARY_KEY, out));
                }
                out.watched.push(t.name.clone());
                // Changes before the confirmation are the polling pass's.
                return Ok(State::Watched {
                    key_columns,
                    after: current,
                    read_at: now,
                });
            }
            State::Watched {
                key_columns,
                after,
                read_at,
            } => (key_columns, after, read_at),
        };
        if after >= current {
            return Ok(State::Watched {
                key_columns,
                after,
                read_at,
            });
        }
        if now.saturating_duration_since(read_at) >= MIN_VALID_CHECK_AFTER {
            match self.port.min_valid_version(&t.name, ctx)? {
                None => return Ok(polled(NOT_TRACKED, out)),
                Some(min_valid) if min_valid > after => {
                    out.whole_pass = true;
                    return Ok(State::Watched {
                        key_columns,
                        after: current,
                        read_at: now,
                    });
                }
                Some(_) => {}
            }
        }
        let q = CtQuery {
            table: t.name.clone(),
            key_columns: key_columns.clone(),
            exclude_columns: t.exclude.clone(),
            bytes_columns: t.bytes.clone(),
            after,
            upto: current,
            limit: Some(WAKE_MAX_CHANGES + 1),
        };
        let changes = self.port.changes(&q, ctx)?;
        if changes.len() > WAKE_MAX_CHANGES {
            out.whole_pass = true;
        } else {
            for c in &changes {
                match check_of(&c.key, c.row.as_ref(), &t.check_column) {
                    Some((key, value)) => {
                        if keys.insert(key.clone()) {
                            out.checks.push((key, value));
                        }
                    }
                    None => out.whole_pass = true,
                }
            }
        }
        Ok(State::Watched {
            key_columns,
            after: current,
            read_at: now,
        })
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The check a change names: the check column of its key, else of its current row; `None`
/// when neither has a value.
pub fn check_of(
    key: &VendorRow,
    row: Option<&VendorRow>,
    check_column: &str,
) -> Option<(String, RawValue)> {
    let named = |r: &VendorRow| {
        column(r, check_column)
            .filter(|v| !matches!(v, RawValue::Null))
            .and_then(|v| invariant_string(v).map(|k| (k, v.clone())))
    };
    named(key).or_else(|| row.and_then(named))
}
