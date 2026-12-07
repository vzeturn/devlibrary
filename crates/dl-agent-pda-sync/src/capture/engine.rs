//! Entry point of the capture library (`Strategies/CaptureEngine.cs`): one method per
//! capture job. The caller (agent host or [`CaptureScheduler`](super::scheduler::CaptureScheduler))
//! decides when to run each; every call is bounded by the poll budget and safe to repeat.

use std::sync::Arc;

use super::context::{CaptureContext, SnapshotProgress};
use super::ct_reader::{CtCycle, CtReader};
use super::error::Result;
use super::governor::CycleDeadline;
use super::key_repair::{KeyRepairCapture, KeyRepairList};
use super::ledger::{LedgerCapture, reopen_exclude, watermark_cursor};
use super::master::MasterScanCapture;
use super::modes::{CaptureModeSettings, CaptureModes};
use super::open_check::{self, OpenCheckCapture};
use super::open_ct_wake::WokenCheck;
use super::options::CaptureOptions;
use super::pipeline::blob_table;
use super::plan::{CapturePlan, PlanTable};
use super::report::CaptureReport;
use super::sinks::{BatchSink, BlobSink, EchoSuppressor, NoEchoSuppressor};
use super::snapshot::{InitialSnapshotRunner, SnapshotResult, cursors_of};
use super::source::CaptureSource;
use super::state::{CaptureState, StateCommit};
use crate::config::time::{SharedClock, SystemClock};
use crate::contracts::catalog::SyncCatalog;
use crate::contracts::mapping::{CatalogRowMapper, MapperOptions};
use crate::util::ctx::Ctx;

/// Keeps the source in snapshot mode (longer statement timeout) while the initial load runs.
struct SnapshotMode(Arc<dyn CaptureSource>);

impl SnapshotMode {
    fn on(source: &Arc<dyn CaptureSource>) -> SnapshotMode {
        source.set_snapshot_mode(true);
        SnapshotMode(Arc::clone(source))
    }
}

impl Drop for SnapshotMode {
    fn drop(&mut self) {
        self.0.set_snapshot_mode(false);
    }
}

/// Wire stream shared by every open-check table, so one check's changes stay in order.
pub const OPEN_STREAM: &str = open_check::STREAM;

/// Cursor holding the text revision the local capture state was built with (ADR 0123).
pub const TEXT_REVISION_CURSOR: &str = "mapper:text_rev";

/// Revision 1: text values lose their trailing spaces
/// ([`trim_fixed_width`](crate::contracts::mapping::transforms::trim_fixed_width)).
pub const TEXT_REVISION: &str = "1";

/// The capture engine.
pub struct CaptureEngine {
    cx: CaptureContext,
    plan: CapturePlan,
    reopen_exclude: Vec<String>,
    repairs: Option<Arc<dyn KeyRepairList>>,
    modes: Option<Arc<CaptureModes>>,
}

impl std::fmt::Debug for CaptureEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureEngine").finish_non_exhaustive()
    }
}

impl CaptureEngine {
    /// An engine over `catalog`. `blob_sink: None` counts blobs as skipped; `echo: None`
    /// never suppresses; `clock: None` is the system clock.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        options: CaptureOptions,
        catalog: &SyncCatalog,
        source: Arc<dyn CaptureSource>,
        state: Arc<dyn CaptureState>,
        sink: Arc<dyn BatchSink>,
        blob_sink: Option<Arc<dyn BlobSink>>,
        echo: Option<Arc<dyn EchoSuppressor>>,
        clock: Option<SharedClock>,
    ) -> Result<CaptureEngine> {
        let plan = CapturePlan::build(catalog, &options)?;
        let mapper = CatalogRowMapper::new(
            catalog.clone(),
            MapperOptions::new((*options.site_time_zone).clone()),
        );
        let reopen_exclude = reopen_exclude(catalog, &plan);
        let cx = CaptureContext::new(
            options,
            source,
            state,
            sink,
            blob_sink,
            mapper,
            echo.unwrap_or_else(|| Arc::new(NoEchoSuppressor)),
            clock.unwrap_or_else(SystemClock::shared),
        );
        Ok(CaptureEngine {
            cx,
            plan,
            reopen_exclude,
            repairs: None,
            modes: None,
        })
    }

    /// The queue of rows `sync.verify` asks to send again by key (ADR 0128); `None`, the
    /// default, keeps [`Self::run_key_repairs`] a no-op.
    pub fn with_key_repairs(mut self, repairs: Option<Arc<dyn KeyRepairList>>) -> CaptureEngine {
        self.repairs = repairs;
        self
    }

    /// The capture mode of every table (RT-1318 S10), resolved from `settings` over the
    /// plan. With the flag off, or no candidate, there are no modes and every job runs
    /// exactly as before.
    pub fn with_change_tracking(mut self, settings: &CaptureModeSettings) -> CaptureEngine {
        self.modes = CaptureModes::resolve(settings, &self.plan);
        self
    }

    /// The capture modes; `None` when every table is polled.
    pub fn capture_modes(&self) -> Option<&Arc<CaptureModes>> {
        self.modes.as_ref()
    }

    /// The capture plan.
    pub fn plan(&self) -> &CapturePlan {
        &self.plan
    }

    fn deadline(&self) -> CycleDeadline {
        CycleDeadline::new(self.cx.options.budget.max_cycle_duration)
    }

    /// Has the next open-check cycle re-read check `check_key` (the invariant text of its
    /// `CheckNo`) even when its phase-1 signature did not move (RT-1309).
    pub fn force_open_check(&self, check_key: &str) {
        let mut forced = self
            .cx
            .open_forced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !forced.iter().any(|k| k == check_key) {
            forced.push(check_key.to_owned());
        }
    }

    /// Queues checks a Change Tracking wake named for the next open-wake pass (RT-1318 L1).
    pub fn wake_open_checks(&self, checks: Vec<WokenCheck>) {
        let mut woken = self
            .cx
            .open_woken
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for c in checks {
            if !woken.iter().any(|w| w.key == c.key) {
                woken.push(c);
            }
        }
    }

    /// The open-wake pass (RT-1318 L1): re-reads only the woken checks, no phase-1
    /// signatures; an empty report when none is queued.
    pub fn run_open_wake(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let woken = std::mem::take(
            &mut *self
                .cx
                .open_woken
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        OpenCheckCapture::new(&self.cx).run_woken(&self.plan.open, &woken, ctx)
    }

    /// One open-check cycle.
    pub fn run_open_checks(&self, ctx: &Ctx) -> Result<CaptureReport> {
        OpenCheckCapture::new(&self.cx).run(&self.plan.open, ctx)
    }

    /// The ledger tail pass; a table Change Tracking reads is skipped (RT-1318 S10).
    pub fn run_ledger_tail(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let ledger = LedgerCapture::new(&self.cx, &self.reopen_exclude);
        let Some(m) = &self.modes else {
            return ledger.tail(&self.plan.ledger, &self.deadline(), ctx);
        };
        let tables = m.polled(&self.plan.ledger);
        let _gate = m.gate_for(&tables);
        let tables = m.polled(&tables);
        let report = ledger.tail(&tables, &self.deadline(), ctx)?;
        Ok(hand_over(m, &tables, report))
    }

    /// The ledger rescan pass, over every ledger table: the safety net of the tables
    /// Change Tracking reads too (RT-1318 S10), held apart from the reader.
    pub fn run_ledger_rescan(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let _gate = self
            .modes
            .as_ref()
            .and_then(|m| m.gate_for(&self.plan.ledger));
        LedgerCapture::new(&self.cx, &self.reopen_exclude).rescan(
            &self.plan.ledger,
            &self.deadline(),
            ctx,
        )
    }

    /// The master scan; a table Change Tracking reads is skipped (RT-1318 S10).
    pub fn run_masters(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let Some(m) = &self.modes else {
            return MasterScanCapture::new(&self.cx).run(&self.plan.masters, ctx);
        };
        let tables = m.polled(&self.plan.masters);
        let _gate = m.gate_for(&tables);
        let tables = m.polled(&tables);
        let report = MasterScanCapture::new(&self.cx).run(&tables, ctx)?;
        Ok(hand_over(m, &tables, report))
    }

    /// The safety net of the masters Change Tracking reads (RT-1318 S10): a full scan of
    /// them, run at the ledger rescan's interval (the ledger rescan covers the ledger
    /// tables). Nothing without modes.
    pub fn run_ct_rescan(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let Some(m) = &self.modes else {
            return Ok(CaptureReport::new());
        };
        let _gate = m.gate();
        let tables = m.tracked(&self.plan.masters);
        if tables.is_empty() {
            return Ok(CaptureReport::new());
        }
        MasterScanCapture::new(&self.cx).run(&tables, ctx)
    }

    /// Sends again, or tombstones, the rows `sync.verify` queued by key (ADR 0128); nothing
    /// without a queue.
    pub fn run_key_repairs(&self, ctx: &Ctx) -> Result<CaptureReport> {
        match &self.repairs {
            None => Ok(CaptureReport::new()),
            Some(q) => {
                let _gate = self.modes.as_ref().map(|m| m.gate());
                KeyRepairCapture::new(&self.cx, &**q).run(&self.plan, &self.deadline(), ctx)
            }
        }
    }

    /// One Change Tracking cycle of `reader` (RT-1318 S9) over the engine's capture modes
    /// (S10); with `capture.change_tracking` off the reader issues no statement and
    /// answers an empty cycle.
    pub fn run_change_tracking(&self, reader: &CtReader, ctx: &Ctx) -> Result<CtCycle> {
        reader.cycle(&self.cx, &self.plan, self.modes.as_deref(), ctx)
    }

    /// Finishes the initial load of ledger tables that were skipped after a schema error (AD1).
    pub fn run_ledger_load_resume(&self, ctx: &Ctx) -> Result<CaptureReport> {
        let _snapshot = SnapshotMode::on(&self.cx.source);
        let _gate = self.modes.as_ref().map(|m| m.gate());
        InitialSnapshotRunner::new(&self.cx).resume_ledger(&self.plan, &self.deadline(), ctx)
    }

    /// Runs (or resumes) the initial load until it completes or the cycle budget is spent.
    pub fn run_initial_snapshot(&self, ctx: &Ctx) -> Result<SnapshotResult> {
        let _snapshot = SnapshotMode::on(&self.cx.source);
        InitialSnapshotRunner::new(&self.cx).run(&self.plan, &self.deadline(), ctx)
    }

    /// Where the initial load stands (`None` before its ledger phase started).
    pub fn snapshot_progress(&self) -> Option<SnapshotProgress> {
        self.cx
            .snapshot_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Drops the remembered open-check signatures so the next cycle reads everything.
    fn forget_signatures(&self) {
        self.cx
            .open_signatures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forget();
    }

    /// Forgets what was sent for every planned table (row and blob shadows, open-check
    /// hashes and miss counters, snapshot progress). Ledger watermarks are kept. Safe to repeat.
    pub fn reset(&self, ctx: &Ctx) -> Result<()> {
        let state = &*self.cx.state;
        for p in self.plan.all() {
            state.reset_table(p.name(), ctx)?;
            state.reset_table(&blob_table(p.name()), ctx)?;
        }
        state.reset_table(open_check::OPEN_TABLE, ctx)?;
        self.forget_signatures();
        let mut commit = StateCommit::default();
        for p in &self.plan.ledger {
            for c in cursors_of(p) {
                commit.cursors.insert(c, None);
            }
        }
        commit.cursors.insert(open_check::MISS_CURSOR, None);
        state.commit(&commit, ctx)
    }

    /// Every wire stream of the plan: [`OPEN_STREAM`] for the open-check tables, else the
    /// table name.
    pub fn streams(&self) -> Vec<String> {
        let mut s = Vec::new();
        if !self.plan.open.is_empty() {
            s.push(OPEN_STREAM.to_owned());
        }
        s.extend(
            self.plan
                .ledger
                .iter()
                .chain(&self.plan.masters)
                .map(|p| p.name().to_owned()),
        );
        s
    }

    /// [`Self::reset`] for the named streams only (ADR 0102). Returns `false`, resetting
    /// nothing, when a stream is not in the plan.
    pub fn reset_streams(&self, streams: &[String], ctx: &Ctx) -> Result<bool> {
        let open = streams.iter().any(|s| s == OPEN_STREAM) && !self.plan.open.is_empty();
        let tables: Vec<_> = self
            .plan
            .ledger
            .iter()
            .chain(&self.plan.masters)
            .filter(|p| streams.iter().any(|s| s == p.name()))
            .collect();
        let mut distinct: Vec<&String> = Vec::new();
        for s in streams {
            if !distinct.contains(&s) {
                distinct.push(s);
            }
        }
        if usize::from(open) + tables.len() != distinct.len() {
            return Ok(false);
        }
        let state = &*self.cx.state;
        let open_tables: Vec<_> = if open {
            self.plan.open.iter().collect()
        } else {
            Vec::new()
        };
        for p in tables.iter().chain(&open_tables) {
            state.reset_table(p.name(), ctx)?;
            state.reset_table(&blob_table(p.name()), ctx)?;
        }
        let mut commit = StateCommit::default();
        for p in self
            .plan
            .ledger
            .iter()
            .filter(|p| tables.iter().any(|t| std::ptr::eq(*t, *p)))
        {
            for c in cursors_of(p) {
                commit.cursors.insert(c, None);
            }
        }
        if open {
            self.forget_signatures();
            state.reset_table(open_check::OPEN_TABLE, ctx)?;
            commit.cursors.insert(open_check::MISS_CURSOR, None);
        }
        state.commit(&commit, ctx)?;
        Ok(true)
    }

    /// `TextUpgradeStreamsAsync` (ADR 0123): `None` when the local state already has the
    /// current [`TEXT_REVISION`]. Otherwise the streams whose history must be sent again
    /// after the mapper's text form changed: the ledger streams that were ever loaded,
    /// because only their rows inside the rescan window are compared again. Masters and open
    /// checks are compared in full on every scan, so they correct themselves and keep their
    /// shadows (a master needs its old keys to send their tombstones). A state that never
    /// loaded a ledger table answers an empty list.
    pub fn text_upgrade_streams(&self, ctx: &Ctx) -> Result<Option<Vec<String>>> {
        let state = &*self.cx.state;
        if state.get_cursor(TEXT_REVISION_CURSOR, ctx)?.as_deref() == Some(TEXT_REVISION) {
            return Ok(None);
        }
        let mut loaded = Vec::new();
        for p in &self.plan.ledger {
            for c in cursors_of(p).into_iter().chain([watermark_cursor(p)]) {
                if state.get_cursor(&c, ctx)?.is_some() {
                    loaded.push(p.name().to_owned());
                    break;
                }
            }
        }
        Ok(Some(loaded))
    }

    /// `MarkTextRevisionAsync`: records that the local state follows the current
    /// [`TEXT_REVISION`].
    pub fn mark_text_revision(&self, ctx: &Ctx) -> Result<()> {
        let mut commit = StateCommit::default();
        commit
            .cursors
            .insert(TEXT_REVISION_CURSOR, Some(TEXT_REVISION.to_owned()));
        self.cx.state.commit(&commit, ctx)
    }
}

/// After a polling pass over `tables` (RT-1318): the tables that took a Change Tracking
/// baseline before it and were read whole by it leave polling, noted in the report. A pass
/// cut by its deadline hands nothing over, nor does a table skipped after a schema error.
fn hand_over(
    modes: &CaptureModes,
    tables: &[PlanTable],
    mut report: CaptureReport,
) -> CaptureReport {
    if report.deadline_hit {
        return report;
    }
    let whole: Vec<PlanTable> = tables
        .iter()
        .filter(|p| {
            !report
                .table_faults
                .iter()
                .any(|f| f.table.eq_ignore_ascii_case(p.name()))
        })
        .cloned()
        .collect();
    for table in modes.poll_passed(&whole) {
        report.notes.push(format!(
            "{table}: polled once after its change tracking baseline, change tracking reads it from now on"
        ));
    }
    report
}
