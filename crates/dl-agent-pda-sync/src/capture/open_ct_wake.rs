//! Change Tracking as a wake signal for the open checks (RT-1318 L1, gap.md Q2/Q4).
//!
//! With `Agent:Capture:OpenCtWake` on, the Change Tracking reader also looks at the
//! open-check (`Tmp*`) tables each time the database version moved: the checks their
//! changes name are handed to the scheduler, whose open-wake pass re-reads only those
//! checks (no phase-1 signatures) and emits what differs from the `$open` shadow. Nothing
//! read here is ever sent: the open-check tables are never Change Tracking candidates
//! ([`super::modes`]), the polling job and its `$open` shadow stay the correctness path,
//! and a wake that is lost or wrong only costs latency.
//!
//! Rules:
//! - The first version seen is the start: history before it wakes nothing.
//! - A table without a primary key, or that the database does not track, is skipped for
//!   the session (it stays polled only); a table whose read fails is skipped until
//!   [`DEFAULT_RETRY_AFTER`] passed and the wake asks for a regular pass instead.
//! - A change whose check cannot be named (a delete of a key without the check column),
//!   or more than [`WAKE_PAGE`] changes, asks for a regular open-check pass.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use super::ct_reader::{CtPort, CtQuery};
use super::error::CaptureError;
use super::modes::DEFAULT_RETRY_AFTER;
use super::plan::{CapturePlan, PlanTable};
use super::source::value_or_null;
use super::util::invariant_string;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

/// The most changes one table's wake read takes per cycle; more ask for a regular pass.
pub const WAKE_PAGE: usize = 256;

/// One check a Change Tracking change named.
#[derive(Debug, Clone, PartialEq)]
pub struct WokenCheck {
    /// The invariant text of its `CheckNo` (the `$open` key).
    pub key: String,
    /// Its `CheckNo` as read.
    pub value: RawValue,
    /// When the reader saw the change.
    pub at: Instant,
}

/// What one wake hands to the scheduler.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenWake {
    /// The checks to re-read now.
    pub checks: Vec<WokenCheck>,
    /// Some change named no check: a regular open-check pass is due now too.
    pub all: bool,
}

/// Where the wake goes (the runner: the scheduler's open-wake pass).
pub type WakeSink = Arc<dyn Fn(OpenWake) + Send + Sync>;

/// What one poll did.
#[derive(Debug, Default)]
pub struct WakeOutcome {
    /// Checks woken.
    pub woken: usize,
    /// A regular pass was asked for.
    pub all: bool,
    /// Tables left out for the session because they have no primary key.
    pub no_pk: Vec<String>,
    /// Tables left out for the session because the database does not track them.
    pub not_tracked: Vec<String>,
    /// Tables whose read failed (skipped until the retry).
    pub failed: Vec<(String, CaptureError)>,
}

#[derive(Debug, Clone)]
enum WakeTable {
    Keys(Vec<String>),
    Skipped,
    Failed { until: Instant },
}

#[derive(Default)]
struct Memory {
    last: Option<i64>,
    tables: HashMap<String, WakeTable>,
}

/// The open-check wake of one capture session.
pub struct OpenCtWake {
    sink: WakeSink,
    memory: Mutex<Memory>,
}

impl std::fmt::Debug for OpenCtWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenCtWake").finish_non_exhaustive()
    }
}

impl OpenCtWake {
    /// A wake that hands what it finds to `sink`.
    pub fn new(sink: WakeSink) -> OpenCtWake {
        OpenCtWake {
            sink,
            memory: Mutex::new(Memory::default()),
        }
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Looks at the open-check tables of `plan` once the version moved to `current`;
    /// calls the sink when a check (or an unnamed change) was found. Failures are
    /// reported in the outcome, never raised: polling still finds every change.
    pub fn poll(
        &self,
        port: &dyn CtPort,
        plan: &CapturePlan,
        current: i64,
        ctx: &Ctx,
    ) -> WakeOutcome {
        let mut out = WakeOutcome::default();
        let Some(after) = self.memory().last else {
            self.memory().last = Some(current);
            return out;
        };
        if after >= current {
            return out;
        }
        let at = Instant::now();
        let mut wake = OpenWake::default();
        for p in &plan.open {
            if ctx.is_done() {
                return out;
            }
            let Some(keys) = self.keys_of(port, p, &mut out, ctx) else {
                continue;
            };
            let q = CtQuery {
                table: p.name().to_owned(),
                key_columns: keys,
                exclude_columns: p.exclude.clone(),
                bytes_columns: p.bytes.clone(),
                after,
                upto: current,
                limit: Some(WAKE_PAGE),
            };
            match port.changes(&q, ctx) {
                Ok(changes) => {
                    wake.all |= changes.len() >= WAKE_PAGE;
                    let col = p.check_column.as_deref().unwrap_or("CheckNo");
                    for c in changes {
                        let value = c
                            .row
                            .as_ref()
                            .map(|r| value_or_null(r, col))
                            .filter(|v| !matches!(v, RawValue::Null))
                            .unwrap_or_else(|| value_or_null(&c.key, col));
                        match invariant_string(&value) {
                            Some(key) if !wake.checks.iter().any(|w| w.key == key) => {
                                wake.checks.push(WokenCheck { key, value, at });
                            }
                            Some(_) => {}
                            None => wake.all = true,
                        }
                    }
                }
                Err(e) => {
                    self.memory().tables.insert(
                        p.name().to_uppercase(),
                        WakeTable::Failed {
                            until: Instant::now() + DEFAULT_RETRY_AFTER,
                        },
                    );
                    wake.all = true;
                    out.failed.push((p.name().to_owned(), e));
                }
            }
        }
        self.memory().last = Some(current);
        out.woken = wake.checks.len();
        out.all = wake.all;
        if !wake.checks.is_empty() || wake.all {
            (self.sink)(wake);
        }
        out
    }

    /// The primary key of `p` when its changes can wake; resolved once per session.
    fn keys_of(
        &self,
        port: &dyn CtPort,
        p: &PlanTable,
        out: &mut WakeOutcome,
        ctx: &Ctx,
    ) -> Option<Vec<String>> {
        let cache = p.name().to_uppercase();
        match self.memory().tables.get(&cache) {
            Some(WakeTable::Keys(k)) => return Some(k.clone()),
            Some(WakeTable::Skipped) => return None,
            Some(WakeTable::Failed { until }) if Instant::now() < *until => return None,
            Some(WakeTable::Failed { .. }) | None => {}
        }
        let resolved = port.primary_key(p.name(), ctx).and_then(|pk| {
            if pk.is_empty() {
                out.no_pk.push(p.name().to_owned());
                return Ok(WakeTable::Skipped);
            }
            Ok(match port.min_valid_version(p.name(), ctx)? {
                None => {
                    out.not_tracked.push(p.name().to_owned());
                    WakeTable::Skipped
                }
                Some(_) => WakeTable::Keys(pk),
            })
        });
        let table = match resolved {
            Ok(t) => t,
            Err(e) => {
                out.failed.push((p.name().to_owned(), e));
                WakeTable::Failed {
                    until: Instant::now() + DEFAULT_RETRY_AFTER,
                }
            }
        };
        self.memory().tables.insert(cache, table.clone());
        match table {
            WakeTable::Keys(k) => Some(k),
            WakeTable::Skipped | WakeTable::Failed { .. } => None,
        }
    }
}
