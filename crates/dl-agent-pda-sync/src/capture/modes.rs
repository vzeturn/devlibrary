//! Capture mode per table (RT-1318 S10, ADR 0011 D2): which captured tables the Change
//! Tracking reader reads and which stay on signature polling.
//!
//! A table is a Change Tracking *candidate* when the flag `capture.change_tracking` is on,
//! the allow list (`Agent:Capture:ChangeTrackingTables`, empty: every table) names it, it
//! is not an open-check table (the `$open` shadow and the miss counters stay with the
//! open-check polling, S9 risk 3) and its catalog does not tolerate duplicate rows. A
//! candidate is in [`CaptureMode::ChangeTracking`] only once the reader confirmed it (the
//! database and the table track changes, its primary key is its catalog key, a read
//! succeeded); before that, after a rejection, after a first-enable baseline until one
//! polling pass over it ended (the reader reads it meanwhile too), and for
//! [`CaptureModeSettings::retry_after`] after a failure it is polled. With the flag off
//! there is no [`CaptureModes`] at all and capture runs exactly as before.
//!
//! The *gate* keeps the reader and the polling jobs that touch a candidate from diffing
//! one table at the same time: a diff of an older read that ran after a newer one would
//! carry the newer `src_ver` and win at the cloud.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::plan::{CapturePlan, CaptureStrategy, PlanTable};
use crate::config::CaptureFlags;
use crate::config::time::Timestamp;
use crate::util::stj::eq_ignore_case;

/// Default of [`CaptureModeSettings::retry_after`].
pub const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);

/// How a table is captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    /// Signature polling (the scheduler's jobs).
    Poll,
    /// The Change Tracking reader.
    ChangeTracking,
}

impl CaptureMode {
    /// The name reported in logs (`CAPTURE_MODE`).
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureMode::Poll => "poll",
            CaptureMode::ChangeTracking => "change_tracking",
        }
    }
}

/// The runtime settings the modes are resolved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureModeSettings {
    /// `capture.change_tracking`.
    pub change_tracking: bool,
    /// The allow list; empty means every eligible table.
    pub tables: Vec<String>,
    /// How long a failed table stays on polling before Change Tracking retries it.
    pub retry_after: Duration,
    /// `Agent:Capture:OpenCtWake` (RT-1318 L1): Change Tracking on the open-check tables
    /// only wakes their polling pass; they never become candidates.
    pub open_ct_wake: bool,
}

impl Default for CaptureModeSettings {
    fn default() -> CaptureModeSettings {
        CaptureModeSettings {
            change_tracking: false,
            tables: Vec::new(),
            retry_after: DEFAULT_RETRY_AFTER,
            open_ct_wake: false,
        }
    }
}

impl CaptureModeSettings {
    /// The settings of the agent's `Agent:Capture` section.
    pub fn from_flags(flags: &CaptureFlags) -> CaptureModeSettings {
        let seconds = u64::try_from(flags.change_tracking_retry_seconds.max(1)).unwrap_or(1);
        CaptureModeSettings {
            change_tracking: flags.change_tracking,
            tables: flags.change_tracking_tables.clone(),
            retry_after: Duration::from_secs(seconds),
            open_ct_wake: flags.change_tracking && flags.open_ct_wake,
        }
    }

    /// Whether `p` may be read by Change Tracking at all (before the database is asked).
    pub fn is_candidate(&self, p: &PlanTable) -> bool {
        self.change_tracking
            && p.strategy != CaptureStrategy::OpenSnapshotDiff
            && !p.table.duplicate_rows_tolerated
            && (self.tables.is_empty() || self.tables.iter().any(|t| eq_ignore_case(t, p.name())))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Live {
    /// Not read yet: polled.
    Unverified,
    /// Read by Change Tracking.
    Tracked,
    /// Took its baseline version without a resync: read by Change Tracking and still
    /// polled, until one polling pass that began after the baseline ended.
    Baselined,
    /// Never read by Change Tracking in this session (primary key is not the catalog key,
    /// or the reader stopped).
    Rejected,
    /// Polled until `until` (unix nanoseconds), then tried again.
    Failed { until: i128 },
}

impl Live {
    fn mode(self) -> CaptureMode {
        match self {
            Live::Tracked => CaptureMode::ChangeTracking,
            _ => CaptureMode::Poll,
        }
    }
}

/// The capture mode of every candidate of one capture session.
pub struct CaptureModes {
    retry_after: Duration,
    tables: Vec<String>,
    live: Mutex<Vec<Live>>,
    gate: Mutex<()>,
}

impl std::fmt::Debug for CaptureModes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureModes")
            .field("modes", &self.modes())
            .finish_non_exhaustive()
    }
}

impl CaptureModes {
    /// The modes of `plan`'s candidates; `None` (capture as before) when the flag is
    /// off or no table is a candidate.
    pub fn resolve(
        settings: &CaptureModeSettings,
        plan: &CapturePlan,
    ) -> Option<Arc<CaptureModes>> {
        if !settings.change_tracking {
            return None;
        }
        let tables: Vec<String> = plan
            .all()
            .filter(|p| settings.is_candidate(p))
            .map(|p| p.name().to_owned())
            .collect();
        if tables.is_empty() {
            return None;
        }
        Some(Arc::new(CaptureModes {
            retry_after: settings.retry_after,
            live: Mutex::new(vec![Live::Unverified; tables.len()]),
            tables,
            gate: Mutex::new(()),
        }))
    }

    fn live(&self) -> MutexGuard<'_, Vec<Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn index(&self, table: &str) -> Option<usize> {
        self.tables.iter().position(|t| eq_ignore_case(t, table))
    }

    /// The candidates, in plan order.
    pub fn tables(&self) -> &[String] {
        &self.tables
    }

    /// The mode of `table` (a table that is no candidate is polled).
    pub fn mode(&self, table: &str) -> CaptureMode {
        self.index(table)
            .map_or(CaptureMode::Poll, |i| self.live()[i].mode())
    }

    /// Every candidate with its mode.
    pub fn modes(&self) -> Vec<(String, CaptureMode)> {
        let live = self.live();
        self.tables
            .iter()
            .zip(live.iter())
            .map(|(t, l)| (t.clone(), l.mode()))
            .collect()
    }

    /// Whether the reader reads `table` now: a candidate that is not rejected and not
    /// waiting for its retry.
    pub fn readable(&self, table: &str, now: Timestamp) -> bool {
        self.index(table).is_some_and(|i| match self.live()[i] {
            Live::Rejected => false,
            Live::Failed { until } => now.unix_nanos() >= until,
            Live::Unverified | Live::Tracked | Live::Baselined => true,
        })
    }

    /// Whether a failed table is due for its retry.
    pub fn retry_due(&self, now: Timestamp) -> bool {
        self.live()
            .iter()
            .any(|l| matches!(l, Live::Failed { until } if now.unix_nanos() >= *until))
    }

    fn set(&self, table: &str, next: Live) -> Option<CaptureMode> {
        let i = self.index(table)?;
        let mut live = self.live();
        let before = live[i].mode();
        live[i] = next;
        (before != next.mode()).then_some(next.mode())
    }

    /// The reader read `table`: it leaves polling, unless it still waits for the polling
    /// pass after its baseline. Returns the new mode when it changed.
    pub fn confirm(&self, table: &str) -> Option<CaptureMode> {
        let i = self.index(table)?;
        if self.live()[i] == Live::Baselined {
            return None;
        }
        self.set(table, Live::Tracked)
    }

    /// `table` took the current version as its baseline without a resync: the reader
    /// reads it from now on and polling keeps it for one more pass ([`Self::poll_passed`]).
    pub fn baseline(&self, table: &str) -> Option<CaptureMode> {
        self.set(table, Live::Baselined)
    }

    /// A polling pass over `tables` ended whole (it ran under the gate, so it began after
    /// any baseline taken before it): the baselined ones leave polling. Returns them.
    pub fn poll_passed(&self, tables: &[PlanTable]) -> Vec<String> {
        let mut live = self.live();
        let mut left = Vec::new();
        for p in tables {
            if let Some(i) = self.index(p.name())
                && live[i] == Live::Baselined
            {
                live[i] = Live::Tracked;
                left.push(self.tables[i].clone());
            }
        }
        left
    }

    /// `table` can never be read by Change Tracking in this session.
    pub fn reject(&self, table: &str) -> Option<CaptureMode> {
        self.set(table, Live::Rejected)
    }

    /// Reading `table` failed (or it is not tracked): polled until the retry.
    pub fn fail(&self, table: &str, now: Timestamp) -> Option<CaptureMode> {
        let until = now.add(self.retry_after).unix_nanos();
        let i = self.index(table)?;
        let mut live = self.live();
        if live[i] == Live::Rejected {
            return None;
        }
        let before = live[i].mode();
        live[i] = Live::Failed { until };
        (before != CaptureMode::Poll).then_some(CaptureMode::Poll)
    }

    /// The whole reader failed: every table it read goes back to polling until the retry.
    /// Returns the tables whose mode changed.
    pub fn fail_all(&self, now: Timestamp) -> Vec<String> {
        let tables = self.tables.clone();
        tables
            .into_iter()
            .filter(|t| self.fail(t, now).is_some())
            .collect()
    }

    /// The reader stopped for good (its thread ended): everything is polled.
    pub fn stop(&self) {
        for l in self.live().iter_mut() {
            *l = Live::Rejected;
        }
    }

    /// The tables of `tables` that are polled now.
    pub fn polled(&self, tables: &[PlanTable]) -> Vec<PlanTable> {
        self.with_mode(tables, CaptureMode::Poll)
    }

    /// The tables of `tables` that Change Tracking reads now.
    pub fn tracked(&self, tables: &[PlanTable]) -> Vec<PlanTable> {
        self.with_mode(tables, CaptureMode::ChangeTracking)
    }

    fn with_mode(&self, tables: &[PlanTable], mode: CaptureMode) -> Vec<PlanTable> {
        tables
            .iter()
            .filter(|p| self.mode(p.name()) == mode)
            .cloned()
            .collect()
    }

    /// Holds the reader and the polling jobs apart.
    pub fn gate(&self) -> MutexGuard<'_, ()> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`Self::gate`] when one of `tables` may also be read by the reader; `None` when
    /// the job touches none, so polling the other tables never waits for the reader.
    pub fn gate_for(&self, tables: &[PlanTable]) -> Option<MutexGuard<'_, ()>> {
        let shared = tables.iter().any(|p| {
            self.index(p.name())
                .is_some_and(|i| self.live()[i] != Live::Rejected)
        });
        shared.then(|| self.gate())
    }
}
