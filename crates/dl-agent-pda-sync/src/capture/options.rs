//! Capture settings (`Strategies/CaptureOptions.cs`).

use std::sync::Arc;
use std::time::Duration;

use super::governor::PollBudget;
use super::util::contains_ignore_case;
use crate::contracts::time::TimeZone;

/// The ledger tables that are logs (shorter snapshot window) by default.
pub const DEFAULT_LOG_TABLES: [&str; 7] = [
    "CheckOpenLog",
    "CheckActivities",
    "TrnActivities",
    "OrderLog",
    "PrintLog",
    "PDASendOrder",
    "PDABillPrint",
];

/// Capture settings.
#[derive(Debug, Clone)]
pub struct CaptureOptions {
    /// Agent id (batch envelope).
    pub agent_id: String,
    /// Time zone of the vendor's naive datetimes; "today" and day buckets are computed in it.
    pub site_time_zone: Arc<TimeZone>,
    /// Poll budget.
    pub budget: PollBudget,
    /// Largest rows+tombstones in one wire batch (2000).
    pub max_rows_per_batch: i32,
    /// Approximate payload cap of one batch (4 MiB, half of the 8 MB request cap).
    pub max_batch_bytes: i32,
    /// Keyset page size for steady-state reads (5000).
    pub page_rows: i32,
    /// Keyset chunk size of the initial snapshot (5000).
    pub snapshot_chunk_rows: i32,
    /// Rolling rescan of the last N calendar days of the closed ledger (3).
    pub rescan_days: i32,
    /// Rows re-read from the end of ledger tables that have no date column (2000).
    pub tail_rescan_rows: i32,
    /// Re-reads of an open check whose rows changed under a NOLOCK read before it is deferred (3).
    pub stable_read_retries: i32,
    /// Open-check cycles between full reads (30). Between them only checks whose
    /// server-side signature changed are read (two-phase detection, ADR 0153); a full read
    /// re-verifies everything, so a signature collision heals within this many cycles.
    /// 1 disables two-phase detection (every cycle reads everything).
    pub open_full_read_every: i32,
    /// Polls an open check must be missing before it is tombstoned (2).
    pub vanish_confirm_polls: i32,
    /// Least time an open check must be missing too, so faster passes do not shrink the
    /// guard against a NOLOCK read that misses a check being rewritten (zero: none).
    pub open_vanish_min_window: Duration,
    /// A table whose signature statement takes longer than this is not signed again until
    /// [`Self::open_slow_reuse`] times that long has passed; the last signature is reused
    /// meanwhile (RT-1318). `None`: every table is signed every cycle.
    pub open_slow_signature: Option<Duration>,
    /// See [`Self::open_slow_signature`] (4, a quarter of the time at most).
    pub open_slow_reuse: u32,
    /// Least time a slow signature is reused. The duty-cycle cap makes the pause after a
    /// pass as long as the pass, so a multiple of the cost alone has run out by the next
    /// pass (zero: the multiple alone decides).
    pub open_slow_min_reuse: Duration,
    /// Sign with the cheaper statement (checksum computed once per row; same signature
    /// text). Per-site hub flag, default off (RT-1318 S25).
    pub open_cheap_signature: bool,
    /// Change Tracking on the open-check tables wakes an immediate pass over just the
    /// changed check (per-site hub flag `openCtWake`, default off, RT-1318 S28). Polling
    /// stays the source of truth.
    pub open_ct_wake: bool,
    /// Least time between two full open-check reads, on top of
    /// [`Self::open_full_read_every`] (zero: cycles alone decide).
    pub open_full_read_min_interval: Duration,
    /// Snapshot window in months (24).
    pub snapshot_window_months: i32,
    /// Snapshot window of log tables in months (6).
    pub log_snapshot_window_months: i32,
    /// Also load history older than the window (low priority, only when nothing else is pending).
    pub include_backfill: bool,
    /// Ledger tables that are logs (matched ignoring case).
    pub log_tables: Vec<String>,
    /// Per-table date column used for day buckets (table matched ignoring case); replaces the built-in map.
    pub day_column_overrides: Vec<(String, String)>,
    /// Open checks poll interval (2 s).
    pub open_interval: Duration,
    /// Duty-cycle cap of the open-check job alone (0.2, as [`PollBudget`]); the cloud
    /// raises it per site so the gap after a pass shrinks (RT-1318).
    pub open_max_duty_cycle: f64,
    /// Ledger tail interval (10 s).
    pub ledger_tail_interval: Duration,
    /// Ledger rescan interval (5 min).
    pub ledger_rescan_interval: Duration,
    /// Masters interval (120 s).
    pub master_interval: Duration,
}

impl CaptureOptions {
    /// Options with the C# defaults.
    pub fn new(agent_id: &str, site_time_zone: Arc<TimeZone>) -> CaptureOptions {
        CaptureOptions {
            agent_id: agent_id.to_owned(),
            site_time_zone,
            budget: PollBudget::default(),
            max_rows_per_batch: 2000,
            max_batch_bytes: 4 * 1024 * 1024,
            page_rows: 5000,
            snapshot_chunk_rows: 5000,
            rescan_days: 3,
            tail_rescan_rows: 2000,
            stable_read_retries: 3,
            open_full_read_every: 30,
            vanish_confirm_polls: 2,
            open_vanish_min_window: Duration::ZERO,
            open_slow_signature: None,
            open_slow_reuse: 4,
            open_slow_min_reuse: Duration::ZERO,
            open_cheap_signature: false,
            open_ct_wake: false,
            open_full_read_min_interval: Duration::ZERO,
            snapshot_window_months: 24,
            log_snapshot_window_months: 6,
            include_backfill: true,
            log_tables: DEFAULT_LOG_TABLES.iter().map(|s| (*s).to_owned()).collect(),
            day_column_overrides: Vec::new(),
            open_interval: Duration::from_secs(2),
            open_max_duty_cycle: PollBudget::default().max_duty_cycle,
            ledger_tail_interval: Duration::from_secs(10),
            ledger_rescan_interval: Duration::from_secs(300),
            master_interval: Duration::from_secs(120),
        }
    }

    /// Whether `table` is a log table.
    pub fn is_log_table(&self, table: &str) -> bool {
        contains_ignore_case(&self.log_tables, table)
    }

    /// The configured day column of `table` (last setting wins, like a dictionary).
    pub fn day_column_override(&self, table: &str) -> Option<&str> {
        self.day_column_overrides
            .iter()
            .rev()
            .find(|(t, _)| crate::util::stj::eq_ignore_case(t, table))
            .map(|(_, c)| c.as_str())
    }
}
