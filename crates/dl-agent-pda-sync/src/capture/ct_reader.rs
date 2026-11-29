//! Change Tracking reader (RT-1318 S9, ADR 0011 D2): a 20 ms poll of
//! `CHANGE_TRACKING_CURRENT_VERSION()` and, once it moved, `CHANGETABLE(CHANGES ..)` of
//! each tracked table into the same row and tombstone batches the polling capture writes.
//!
//! The logic is pure over two ports: [`CtPort`] (the SQL side, [`ct_sql`](super::ct_sql))
//! and [`CtFallback`] (the existing full resync). Rules:
//! - With the flag off the reader issues no statement at all.
//! - A cycle reads the current version first and every table's changes up to it
//!   (`SYS_CHANGE_VERSION <= current`), so a change committed after the version was read is
//!   left for the next cycle and nothing falls between two cycles.
//! - The version of a table (cursor `ct:{table}`) is committed together with the last batch
//!   of its changes, after the sink accepted it ([`BatchWriter`](super::writer::BatchWriter)):
//!   a crash re-reads the same changes, which the cloud's seq/row guards ack as duplicates.
//! - No stored version, or one older than `CHANGE_TRACKING_MIN_VALID_VERSION`: the table
//!   falls back to the full resync and its version becomes the current version read before
//!   the resync was asked for.
//! - A table is read by Change Tracking only when its catalog key is exactly its primary key
//!   (a delete carries only the primary key; it must name one wire row).
//!
//! Not wired into the runner yet: slice 10 chooses the capture mode per table and runs
//! [`CtReader::run`] beside the polling capture.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::codecs::key_codec;
use super::context::CaptureContext;
use super::engine::{CaptureEngine, OPEN_STREAM};
use super::error::{CaptureError, ErrorKind, Result};
use super::pipeline::{CapturedRow, ChangeSet, TombChange, rule_of};
use super::plan::{CapturePlan, CaptureStrategy, PlanTable};
use super::report::{CaptureReport, RejectedRow};
use super::source::{VendorRow, value_or_null};
use super::state::StateCommit;
use super::util::invariant_string;
use super::writer::Cursors;
use crate::contracts::mapping::MappingError;
use crate::contracts::wire::SyncTombstone;
use crate::util::ctx::Ctx;
use crate::util::hop_clock::PassStamp;
use crate::util::stj::eq_ignore_case;

/// How often the current version is polled.
pub const CT_POLL_INTERVAL: Duration = Duration::from_millis(20);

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

/// The changes of one table in `(after, upto]`.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The current version read at the start of the cycle (inclusive).
    pub upto: i64,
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

    /// The changes of `q.table` after `q.after` up to `q.upto`, in version order.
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

/// The existing full resync (shadow manifest / key repair) of one table.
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
    /// The version moved past the last cycle's, so the tables were looked at.
    pub moved: bool,
    /// Tables whose changes were read.
    pub read: Vec<String>,
    /// Tables sent to the full resync.
    pub fallbacks: Vec<String>,
    /// Tables the database does not track.
    pub not_tracked: Vec<String>,
    /// Tables whose primary key is not their catalog key (never read by Change Tracking).
    pub ineligible: Vec<String>,
    /// Batches, rejected rows, table faults and notes.
    pub report: CaptureReport,
}

#[derive(Debug, Clone)]
enum Keys {
    Eligible(Vec<String>),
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
    memory: Mutex<Memory>,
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
            memory: Mutex::new(Memory::default()),
        }
    }

    /// Whether the flag is on.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Polls every [`CT_POLL_INTERVAL`] until `ctx` ends; a failed cycle goes to
    /// `on_error` (the caller logs it) and the next cycle retries. Returns at once with the
    /// flag off.
    pub fn run(&self, engine: &CaptureEngine, ctx: &Ctx, on_error: &mut dyn FnMut(&CaptureError)) {
        if !self.enabled {
            return;
        }
        while !ctx.is_done() {
            let started = Instant::now();
            if let Err(e) = engine.run_change_tracking(self, ctx) {
                if e.is_cancelled() || ctx.is_done() {
                    return;
                }
                on_error(&e);
            }
            if !ctx.sleep(pace(started.elapsed())) {
                return;
            }
        }
    }

    /// One cycle over the engine's context and plan.
    pub fn cycle(&self, cx: &CaptureContext, plan: &CapturePlan, ctx: &Ctx) -> Result<CtCycle> {
        let mut out = CtCycle::default();
        if !self.enabled {
            return Ok(out);
        }
        let Some(current) = self.port.current_version(ctx)? else {
            out.report
                .notes
                .push("change tracking is off on the database".to_owned());
            return Ok(out);
        };
        out.current_version = Some(current);
        if self.memory().last_seen == Some(current) {
            return Ok(out);
        }
        // RT-1318: the batches of this cycle carry the moment the move was seen as t_detected.
        let _pass = PassStamp::begin();
        out.moved = true;
        for name in &self.tables {
            if ctx.is_done() {
                return Err(CaptureError::cancelled());
            }
            let Some(p) = plan.find(name) else {
                out.report.notes.push(format!(
                    "{name}: change tracking skipped, the table is not planned"
                ));
                continue;
            };
            if !cx.exists(p.name(), ctx)? {
                out.report.table_missing(p.name(), p.table.optional_on_site);
                continue;
            }
            let mut report = std::mem::take(&mut out.report);
            let r = CaptureContext::guard_table(p, &mut report, ctx, |r| {
                self.table(cx, p, current, &mut out, r, ctx)
            });
            out.report = report;
            r?;
        }
        self.memory().last_seen = Some(current);
        Ok(out)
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

    fn table(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        current: i64,
        out: &mut CtCycle,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<()> {
        let Keys::Eligible(key_columns) = self.keys_of(p, ctx)? else {
            out.ineligible.push(p.name().to_owned());
            return Ok(());
        };
        let cursor = version_cursor(p.name());
        let stored = parse_version(cx.state.get_cursor(&cursor, ctx)?.as_deref(), &cursor)?;
        if stored.is_some_and(|s| s >= current) {
            return Ok(());
        }
        let Some(min_valid) = self.port.min_valid_version(p.name(), ctx)? else {
            out.not_tracked.push(p.name().to_owned());
            return Ok(());
        };
        let after = match stored {
            None => {
                return self.fall_back(cx, p, current, CtFallbackReason::NoVersion, out, ctx);
            }
            Some(stored) if min_valid > stored => {
                let reason = CtFallbackReason::VersionTooOld { stored, min_valid };
                return self.fall_back(cx, p, current, reason, out, ctx);
            }
            Some(stored) => stored,
        };
        let q = CtQuery {
            table: p.name().to_owned(),
            key_columns,
            exclude_columns: p.exclude.clone(),
            bytes_columns: p.bytes.clone(),
            after,
            upto: current,
        };
        let changes = self.port.changes(&q, ctx)?;
        let set = self.change_set(cx, p, &q, changes, report, ctx)?;
        let mut cursors = Cursors::new();
        cursors.insert(cursor, Some(current.to_string()));
        let stream = (p.strategy == CaptureStrategy::OpenSnapshotDiff).then_some(OPEN_STREAM);
        cx.flush(
            &CaptureContext::target_of(p, stream),
            &set,
            None,
            Some(&cursors),
            report,
            ctx,
        )?;
        out.read.push(p.name().to_owned());
        Ok(())
    }

    fn fall_back(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        current: i64,
        reason: CtFallbackReason,
        out: &mut CtCycle,
        ctx: &Ctx,
    ) -> Result<()> {
        self.fallback.resync(p.name(), reason, ctx)?;
        let mut commit = StateCommit::default();
        commit
            .cursors
            .insert(version_cursor(p.name()), Some(current.to_string()));
        cx.state.commit(&commit, ctx)?;
        out.fallbacks.push(p.name().to_owned());
        Ok(())
    }

    /// Upserts for the inserted and updated rows (diffed against the shadow, echoes kept
    /// back, as the polling capture does) and tombstones for the deleted keys.
    fn change_set(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        q: &CtQuery,
        changes: Vec<CtChange>,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<ChangeSet> {
        let mut rows = Vec::new();
        let mut deletes = Vec::new();
        let mut gone = 0usize;
        for c in changes {
            if c.version > q.upto {
                return Err(CaptureError::invalid_operation(format!(
                    "{}: change tracking returned version {} past {}",
                    p.name(),
                    c.version,
                    q.upto
                )));
            }
            match (c.op, c.row) {
                (CtOp::Delete, _) => deletes.push(c.key),
                (_, Some(row)) => rows.push(row),
                (_, None) => gone += 1,
            }
        }
        if gone > 0 {
            report.notes.push(format!(
                "{}: {gone} changed rows were deleted since, their deletes come next cycle",
                p.name()
            ));
        }
        let bucket = |r: &CapturedRow| bucket_of(p, &r.raw);
        let (_, mut set) = cx.diff_page(p, rows, &bucket, report, ctx)?;
        let src_ver = cx.src_ver.next();
        for key in deletes {
            match cx.mapper.map(p.name(), &key) {
                Ok(m) => set.tombstones.push(TombChange {
                    state_key: key_codec::encode(&m.key),
                    tombstone: SyncTombstone {
                        key: m.key,
                        src_ver,
                        reason: Some("deleted".to_owned()),
                    },
                }),
                Err(e @ (MappingError::MissingKey { .. } | MappingError::ValueFormat { .. })) => {
                    report.rejected.push(RejectedRow {
                        table: p.name().to_owned(),
                        reason: e.to_string(),
                        rule: rule_of(&e),
                    });
                }
                Err(e) => return Err(CaptureError::new(ErrorKind::Other, e.to_string())),
            }
        }
        Ok(set)
    }
}

/// The shadow bucket a row lands in: its check (open checks), its day (ledger), else `-`.
fn bucket_of(p: &PlanTable, raw: &VendorRow) -> String {
    if let Some(col) = p.check_column.as_deref()
        && let Some(check) = invariant_string(&value_or_null(raw, col))
    {
        return check;
    }
    CaptureContext::day_of(p, raw).unwrap_or_else(|| "-".to_owned())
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
    fn a_stored_version_parses_or_fails_loudly() {
        assert_eq!(parse_version(None, "ct:T").unwrap(), None);
        assert_eq!(parse_version(Some("42"), "ct:T").unwrap(), Some(42));
        assert_eq!(
            parse_version(Some("x"), "ct:T").unwrap_err().kind,
            ErrorKind::Format
        );
    }
}
