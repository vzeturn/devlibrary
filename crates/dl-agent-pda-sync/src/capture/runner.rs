//! The agent's capture loop over the capture engine (port of the agent's
//! `Capture/SqlCaptureRunner.cs` and `ICaptureRunner.cs`).
//!
//! Reads SMILE_POS with SELECT only, diffs against its local state and enqueues batches in
//! the durable outbox. One session = one engine built from the current runtime config; it
//! runs the initial load until complete, then the scheduler (open checks, ledger
//! tail/rescan, masters) until the config changes or a resnapshot is requested. Any other
//! failure ends the session, is reported through [`CaptureStatus`] with a stable code,
//! logged, and retried with exponential back-off. Delivery is at-least-once: the capture
//! state is committed only after the outbox accepted the batch.

use std::borrow::Cow;
use std::sync::atomic::AtomicI32;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::context::SnapshotProgress;
use super::ct_wiring::ChangeTrackingDependencies;
use super::engine::CaptureEngine;
use super::error::{CaptureError, ErrorKind, Result};
use super::failure::{CaptureFailureInfo, classify};
use super::governor::{PollBudget, PollGovernor};
use super::nudge::UploadWake;
use super::options::CaptureOptions;
use super::pass_stats::PassStats;
use super::plan::CapturePlan;
use super::report::{CaptureReport, RejectedRow};
use super::scheduler::CaptureScheduler;
use super::schema_health::degrades_module;
use super::sinks::NoEchoSuppressor;
use super::sinks_bridge::{
    BatchStore, BlobStore, OutboxBatchSink, QueueBlobSink, RuntimeConfigSource,
};
use super::source::CaptureSource;
use super::state::CaptureState;
use super::status::{self, CaptureStatusTracker};
use super::util::contains_ignore_case;
use crate::config::time::{SharedClock, Timestamp};
use crate::config::{RuntimeConfig, codes};
use crate::contracts::catalog::SyncCatalog;
use crate::contracts::time::TimeZone;
use crate::contracts::wire::StreamLag;
use crate::outbox::CaptureStatus;
use crate::reporting::log::{Level, Logger, Value};
use crate::reporting::sql_error;
use crate::transport::RetryPolicy;
use crate::util::ctx::Ctx;
use crate::util::stj::eq_ignore_case;

#[path = "runner_nudge.rs"]
mod nudge_impl;
#[path = "runner_schedule.rs"]
mod schedule_impl;

pub use schedule_impl::CHANGE_TRACKING_JOB;

/// `ILogger<SqlCaptureRunner>`: the log category.
pub const RUNNER_CATEGORY: &str = "MM.PdaOrder.SyncAgent.Capture.SqlCaptureRunner";

/// How often a table that keeps failing with a schema error is reported again.
pub const SKIPPED_TABLE_REPORT_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Pacing of the capture jobs that is not cloud-tunable (`CaptureTimings`).
#[derive(Debug, Clone, Copy)]
pub struct CaptureTimings {
    /// Cycle deadline, duty-cycle cap and busy back-off cap shared by every job.
    pub budget: PollBudget,
    /// Base gap between initial-load passes (1 s).
    pub snapshot_pass_interval: Duration,
    /// Ledger tail interval (10 s).
    pub ledger_tail_interval: Duration,
    /// Ledger rescan interval (5 min).
    pub ledger_rescan_interval: Duration,
    /// Floor for the cloud-pushed open-check poll (50 ms; was 250 ms in RT-1309, lowered by RT-1318 S11: a POS change is seen
    /// within the sub-second target when the cloud sets `openCheckPollMs` low).
    pub min_open_interval: Duration,
    /// Floor for the cloud-pushed master scan interval (10 s).
    pub min_master_interval: Duration,
    /// [`CaptureOptions::open_slow_signature`] (20 ms).
    pub open_slow_signature: Option<Duration>,
    /// [`CaptureOptions::open_slow_min_reuse`] (1 s).
    pub open_slow_min_reuse: Duration,
    /// [`CaptureOptions::open_full_read_min_interval`] (60 s).
    pub open_full_read_min_interval: Duration,
    /// [`CaptureOptions::open_vanish_min_window`] (1 s).
    pub open_vanish_min_window: Duration,
}

impl Default for CaptureTimings {
    fn default() -> CaptureTimings {
        CaptureTimings {
            budget: PollBudget::default(),
            snapshot_pass_interval: Duration::from_secs(1),
            ledger_tail_interval: Duration::from_secs(10),
            ledger_rescan_interval: Duration::from_secs(300),
            min_open_interval: Duration::from_millis(50),
            min_master_interval: Duration::from_secs(10),
            open_slow_signature: Some(Duration::from_millis(20)),
            open_slow_min_reuse: Duration::from_secs(1),
            open_full_read_min_interval: Duration::from_secs(60),
            open_vanish_min_window: Duration::from_secs(1),
        }
    }
}

/// Builds the SMILE_POS reader of a session (production: [`super::SqlServerCaptureSource`]
/// as `pda_sync`).
pub type SourceFactory = Arc<dyn Fn() -> Result<Arc<dyn CaptureSource>> + Send + Sync>;
/// Opens the diff state of a session (production: `capture.db`); dropped at its end.
pub type StateFactory = Arc<dyn Fn() -> Result<Arc<dyn CaptureState>> + Send + Sync>;
/// Resolves the site time zone of a session.
pub type ZoneFactory = Arc<dyn Fn() -> Result<Arc<TimeZone>> + Send + Sync>;

/// What the runner builds each capture session from (`CaptureRunnerDependencies`).
/// Factories run per session, so a re-enroll's new SQL password, a reopened local store
/// or a corrected time zone is picked up on the next retry without a restart.
#[derive(Clone)]
pub struct CaptureRunnerDependencies {
    /// Read-only SMILE_POS reader.
    pub source: SourceFactory,
    /// Diff state (shadows, watermarks, cursors).
    pub state: StateFactory,
    /// The blob queue.
    pub blobs: Arc<dyn BlobStore>,
    /// The sync catalog.
    pub catalog: Arc<SyncCatalog>,
    /// Agent id (batch envelope).
    pub agent_id: String,
    /// The site time zone.
    pub site_time_zone: ZoneFactory,
    /// Pacing.
    pub timings: CaptureTimings,
    /// Woken after an open-check run a nudge asked for (ADR 0104 §4); `None`: the uploader
    /// keeps its own pace.
    pub upload_wake: Option<Arc<UploadWake>>,
    /// Change Tracking (RT-1318 S10); `None`: every table is polled, as before.
    pub change_tracking: Option<ChangeTrackingDependencies>,
    /// Where every scheduler pass's timing goes (RT-1318; the module's heartbeat metrics).
    pub pass_stats: Arc<PassStats>,
}

#[derive(Default)]
struct Problems {
    failures: i32,
    rejected_seen: Vec<(String, String)>,
    missing_seen: Vec<(String, String)>,
    skipped_tables: Vec<(String, Timestamp)>,
}

struct Shared {
    deps: CaptureRunnerDependencies,
    retry: RetryPolicy,
    clock: SharedClock,
    log: Logger,
    status: CaptureStatusTracker,
    problems: Mutex<Problems>,
    scheduler: Mutex<Option<Arc<CaptureScheduler>>>,
    open_nudges: AtomicI32,
}

/// The capture runner (`SqlCaptureRunner`). Cheap to clone (shared state).
#[derive(Clone)]
pub struct SqlCaptureRunner(Arc<Shared>);

impl std::fmt::Debug for SqlCaptureRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlCaptureRunner").finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Value identity of the runtime config fields that shape a session (`ConfigKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConfigKey {
    open_ms: i32,
    master_seconds: i32,
    rescan_days: i32,
    history_months: i32,
    open_duty_pct: i32,
    open_slow_min_reuse_ms: Option<i32>,
    open_cheap_signature: bool,
    open_ct_wake: bool,
    allowlist: String,
}

impl ConfigKey {
    /// A `null` allowlist entry fails like the C# `t.ToUpperInvariant()` on null
    /// (`NullReferenceException`, reported as `CAPTURE_FAILED`).
    fn of(c: &RuntimeConfig) -> Result<ConfigKey> {
        let mut names: Vec<String> = Vec::new();
        for t in c.table_allowlist.iter().flatten() {
            let Some(t) = t else {
                return Err(CaptureError::new(
                    ErrorKind::NullReference,
                    "Object reference not set to an instance of an object.",
                ));
            };
            let up = t.to_uppercase();
            if !names.contains(&up) {
                names.push(up);
            }
        }
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        Ok(ConfigKey {
            open_ms: c.open_check_poll_ms,
            master_seconds: c.master_scan_seconds,
            rescan_days: c.closed_rescan_days,
            history_months: c.history_months,
            open_duty_pct: c.open_check_duty_pct,
            open_slow_min_reuse_ms: c.open_slow_min_reuse_ms,
            open_cheap_signature: c.open_cheap_signature,
            open_ct_wake: c.open_ct_wake,
            allowlist: names.join("\n"),
        })
    }
}

/// `rule=count` pairs, most frequent first, e.g. `missing_key:PrintType=783`
/// (`RuleCounts`).
pub fn rule_counts<'a>(rows: impl IntoIterator<Item = &'a RejectedRow>) -> String {
    let mut groups: Vec<(&str, usize)> = Vec::new();
    for r in rows {
        match groups.iter_mut().find(|(k, _)| *k == r.rule) {
            Some(g) => g.1 += 1,
            None => groups.push((&r.rule, 1)),
        }
    }
    groups.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.encode_utf16().cmp(b.0.encode_utf16()))
    });
    groups
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Safe facts of a session failure for its site event (`FailureDetail`): exception type,
/// SQL number/class, and for a schema error the identifier SQL Server named and the table
/// being read. Never the message (it can quote values).
pub fn failure_detail(error: &CaptureError) -> dl_json::Map {
    let mut detail = dl_json::Map::new();
    detail.insert("exception", error.short_type_name());
    sql_error::add_to(&mut detail, Some(&error.to_exception()));
    if !detail.contains_key("capture_table")
        && let Some(table) = error.table_of()
    {
        detail.insert("capture_table", table);
    }
    detail
}

fn millis(ms: i32) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// The capture options of a runtime config, clamped to safe values (`OptionsFor`).
pub fn options_for(
    runtime: &RuntimeConfig,
    zone: Arc<TimeZone>,
    agent_id: &str,
    timings: &CaptureTimings,
) -> CaptureOptions {
    let window = runtime.history_months.clamp(1, 120);
    let mut o = CaptureOptions::new(agent_id, zone);
    o.budget = timings.budget;
    o.rescan_days = runtime.closed_rescan_days.clamp(1, 31);
    o.snapshot_window_months = window;
    o.log_snapshot_window_months = window.min(6);
    o.open_interval = millis(runtime.open_check_poll_ms).max(timings.min_open_interval);
    o.open_max_duty_cycle = f64::from(runtime.open_check_duty_pct.clamp(1, 90)) / 100.0;
    o.master_interval =
        Duration::from_secs(u64::try_from(runtime.master_scan_seconds).unwrap_or(0))
            .max(timings.min_master_interval);
    o.ledger_tail_interval = timings.ledger_tail_interval;
    o.ledger_rescan_interval = timings.ledger_rescan_interval;
    o.open_slow_signature = timings.open_slow_signature;
    // Per-site override from the hub config; unset keeps the agent default.
    o.open_slow_min_reuse = match runtime.open_slow_min_reuse_ms {
        Some(ms) => Duration::from_millis(u64::try_from(ms.clamp(0, 60_000)).unwrap_or(0)),
        None => timings.open_slow_min_reuse,
    };
    o.open_cheap_signature = runtime.open_cheap_signature;
    o.open_ct_wake = runtime.open_ct_wake;
    o.open_full_read_min_interval = timings.open_full_read_min_interval;
    o.open_vanish_min_window = timings.open_vanish_min_window;
    o
}

/// The catalog limited to the cloud-pushed allowlist (`None` or empty = every catalog
/// table, borrowed as is). Tables match ignoring case.
pub fn allowlisted<'a>(
    catalog: &'a SyncCatalog,
    allowlist: Option<&[Option<String>]>,
) -> Cow<'a, SyncCatalog> {
    let Some(list) = allowlist.filter(|l| !l.is_empty()) else {
        return Cow::Borrowed(catalog);
    };
    let wanted: Vec<&str> = list.iter().filter_map(|t| t.as_deref()).collect();
    let mut c = catalog.clone();
    c.tables.retain(|t| contains_ignore_case(&wanted, &t.table));
    Cow::Owned(c)
}

fn restart_reason(
    queue: &dyn BatchStore,
    config: &dyn RuntimeConfigSource,
    key: &ConfigKey,
) -> Result<Option<&'static str>> {
    if queue.needs_resnapshot()? {
        return Ok(Some("resnapshot requested"));
    }
    if !queue.pending_stream_resnapshot()?.is_empty() {
        return Ok(Some("stream resnapshot requested"));
    }
    Ok((ConfigKey::of(&config.current())? != *key).then_some("runtime config changed"))
}

#[path = "runner_resets.rs"]
mod resets;

fn distinct(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in items {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

impl SqlCaptureRunner {
    /// A runner; the initial status plan is the whole catalog with the default config.
    pub fn new(
        deps: CaptureRunnerDependencies,
        retry: RetryPolicy,
        clock: SharedClock,
        log: &Logger,
    ) -> Result<SqlCaptureRunner> {
        let options = options_for(
            &RuntimeConfig::default(),
            Arc::new(TimeZone::utc()),
            &deps.agent_id,
            &deps.timings,
        );
        let plan = CapturePlan::build(&deps.catalog, &options)?;
        let status = CaptureStatusTracker::new(clock.clone(), &plan);
        Ok(SqlCaptureRunner(Arc::new(Shared {
            deps,
            retry,
            clock,
            log: log.for_category(RUNNER_CATEGORY),
            status,
            problems: Mutex::new(Problems::default()),
            scheduler: Mutex::new(None),
            open_nudges: AtomicI32::new(0),
        })))
    }

    /// The status tracker.
    pub fn status(&self) -> &CaptureStatusTracker {
        &self.0.status
    }

    /// The scheduler pass timings (RT-1318).
    pub fn pass_stats(&self) -> &Arc<PassStats> {
        &self.0.deps.pass_stats
    }

    /// Safe facts about the current capture error for its site event.
    pub fn capture_error_detail(&self) -> Option<dl_json::Map> {
        self.0.status.error_detail()
    }

    /// Runs capture until `ctx` is cancelled (`RunAsync`). Every failure is reported and
    /// retried; this returns only on cancellation.
    pub fn run(&self, queue: Arc<dyn BatchStore>, config: Arc<dyn RuntimeConfigSource>, ctx: &Ctx) {
        let s = &self.0;
        while !ctx.is_done() {
            match s.run_session(&queue, &config, ctx) {
                Ok(()) => {}
                Err(e) if ctx.is_done() => {
                    if !e.is_cancelled() {
                        s.log.write(
                            Level::Debug,
                            Some(e.to_exception()),
                            "Capture stopped while a read was in flight",
                            &[],
                        );
                    }
                    return;
                }
                Err(e) => {
                    if !s.back_off(&e, ctx) {
                        return;
                    }
                }
            }
        }
    }
}

impl CaptureStatus for SqlCaptureRunner {
    fn sql_reachable(&self) -> bool {
        self.0.status.sql_reachable()
    }

    fn streams(&self) -> Vec<StreamLag> {
        self.0.status.stream_lags()
    }

    fn capture_error(&self) -> Option<String> {
        self.0.status.error()
    }
}

impl crate::reporting::CaptureHealth for SqlCaptureRunner {
    fn capture_error_detail(&self) -> Option<dl_json::Map> {
        self.0.status.error_detail()
    }
}

impl Shared {
    /// Records and logs a failed session, then waits; false when the wait was cancelled.
    fn back_off(&self, e: &CaptureError, ctx: &Ctx) -> bool {
        let failure = classify(e);
        self.status.failed(&failure, Some(&failure_detail(e)));
        let failures = {
            let mut p = lock(&self.problems);
            p.failures += 1;
            p.failures
        };
        let attempt = u32::try_from(failures.min(10)).unwrap_or(10);
        let delay = self.retry.delay_for(attempt, None);
        if matches!(e.kind, ErrorKind::Backpressure(_)) {
            self.log.warn(
                "Capture paused ({Code}): {Reason} Retry {Failures} in {Delay}",
                &[
                    Value::from(&failure.code),
                    Value::from(&e.message),
                    Value::from(failures),
                    Value::from(delay),
                ],
            );
        } else {
            self.log.error_ex(
                e.to_exception(),
                "Capture failed with {Code} ({Failures} in a row); retrying in {Delay}",
                &[
                    Value::from(&failure.code),
                    Value::from(failures),
                    Value::from(delay),
                ],
            );
        }
        (self.retry.sleep)(delay, ctx)
    }

    fn run_session(
        self: &Arc<Self>,
        queue: &Arc<dyn BatchStore>,
        config: &Arc<dyn RuntimeConfigSource>,
        ctx: &Ctx,
    ) -> Result<()> {
        let runtime = config.current();
        let key = ConfigKey::of(&runtime)?;
        let zone = (self.deps.site_time_zone)()?;
        let options = options_for(&runtime, zone, &self.deps.agent_id, &self.deps.timings);
        let catalog = allowlisted(&self.deps.catalog, runtime.table_allowlist.as_deref());
        let state = (self.deps.state)()?;
        // NoEchoSuppressor (ADR 0029): the effects of replayed site commands must reach the
        // cloud mirror through normal capture.
        let engine = Arc::new(
            CaptureEngine::new(
                options.clone(),
                &catalog,
                (self.deps.source)()?,
                state,
                Arc::new(OutboxBatchSink::new(queue.clone())),
                Some(Arc::new(QueueBlobSink::new(self.deps.blobs.clone()))),
                Some(Arc::new(NoEchoSuppressor)),
                Some(self.clock.clone()),
            )?
            .with_key_repairs(queue.key_repairs())
            .with_change_tracking(&self.ct_settings()),
        );
        let plan = engine.plan();
        self.status.use_plan(plan);
        self.log.info(
            "Capture session started: {Open} open-check, {Ledger} ledger and {Masters} master tables; history {Months} months, rescan {Days} days",
            &[
                Value::from(plan.open.len()),
                Value::from(plan.ledger.len()),
                Value::from(plan.masters.len()),
                Value::from(options.snapshot_window_months),
                Value::from(options.rescan_days),
            ],
        );

        self.session_resets(&engine, &**queue, ctx)?;

        if self.initial_load(&engine, &**queue, &**config, &key, ctx)? {
            queue.stream_resnapshot_captured()?;
            self.schedule(&engine, &options, queue, config, &key, ctx)?;
        }
        Ok(())
    }

    /// Runs initial-load passes until complete (true) or the session must restart (false).
    fn initial_load(
        &self,
        engine: &CaptureEngine,
        queue: &dyn BatchStore,
        config: &dyn RuntimeConfigSource,
        key: &ConfigKey,
        ctx: &Ctx,
    ) -> Result<bool> {
        let timings = &self.deps.timings;
        let mut governor = PollGovernor::new(timings.budget);
        let mut pass = 0;
        loop {
            pass += 1;
            let started = Instant::now();
            let mut busy = false;
            match engine.run_initial_snapshot(ctx) {
                Ok(result) => {
                    self.on_job_completed(status::SNAPSHOT_JOB, Some(&result.report), None, None);
                    if result.complete {
                        self.deps.pass_stats.set_snapshot_progress(None);
                        if pass > 1 {
                            self.log.info(
                                "Initial load complete after {Passes} passes",
                                &[Value::from(pass)],
                            );
                        }
                        return Ok(true);
                    }
                }
                Err(e) if e.is_busy() => {
                    busy = true;
                    self.on_job_completed(
                        status::SNAPSHOT_JOB,
                        None,
                        Some(&e),
                        engine.snapshot_progress(),
                    );
                }
                Err(e) => return Err(e),
            }
            if let Some(reason) = restart_reason(queue, config, key)? {
                self.log.info(
                    "Capture session restarts during the initial load: {Reason}",
                    &[Value::from(reason)],
                );
                return Ok(false);
            }
            let delay =
                governor.next_delay(timings.snapshot_pass_interval, started.elapsed(), busy);
            if !ctx.sleep(delay) {
                return Err(CaptureError::cancelled());
            }
        }
    }

    fn on_job_completed(
        &self,
        job: &str,
        report: Option<&CaptureReport>,
        busy: Option<&CaptureError>,
        progress: Option<SnapshotProgress>,
    ) {
        if let Some(b) = busy {
            // A statement that timed out is CAPTURE_SLOW (the POS answers, slowly), not
            // an outage; the detail carries how far the first pass got.
            let failure = classify(b);
            let mut detail = failure_detail(b);
            if let Some(p) = &progress {
                detail.insert("snapshot_phase", p.phase.as_str());
                detail.insert("tables_done", p.done);
                detail.insert("tables_total", p.total);
                detail.insert("progress_pct", p.percent());
            }
            self.status.failed(&failure, Some(&detail));
            self.deps
                .pass_stats
                .set_snapshot_progress(progress.as_ref().map(SnapshotProgress::percent));
            self.log.info(
                "Capture {Job} backed off, SMILE_POS is busy or slow ({Code}): {Reason}",
                &[
                    Value::from(job),
                    Value::from(&failure.code),
                    Value::from(&b.message),
                ],
            );
            return;
        }
        let Some(report) = report else { return };
        let mut p = lock(&self.problems);
        if p.failures > 0 {
            self.log.info(
                "Capture recovered after {Failures} failed attempts",
                &[Value::from(p.failures)],
            );
            p.failures = 0;
        }
        self.status.succeeded(job, report);
        self.log.debug(
            "Capture {Job}: {Batches} batches, {Rows} rows, {Tombstones} tombstones, {Blobs} blobs, {Deferred} checks deferred, deadline hit {DeadlineHit}",
            &[
                Value::from(job),
                Value::from(report.batches),
                Value::from(report.rows_sent),
                Value::from(report.tombstones_sent),
                Value::from(report.blobs_sent),
                Value::from(report.unstable_checks_deferred),
                Value::from(report.deadline_hit),
            ],
        );
        if self.log.is_enabled(Level::Debug) {
            for note in distinct(report.notes.iter().cloned()) {
                self.log.debug(
                    "Capture {Job}: {Note}",
                    &[Value::from(job), Value::from(note)],
                );
            }
        }
        self.log_problem_changes(&mut p, job, report);
        self.track_skipped_tables(&mut p, job, report);
    }

    /// Tables skipped after a schema error (AD1): reported when first seen and then once
    /// per [`SKIPPED_TABLE_REPORT_INTERVAL`]; the first clean run is reported as recovered.
    /// The heartbeat shows `SQL_SCHEMA_MISMATCH` while any is skipped.
    fn track_skipped_tables(&self, p: &mut Problems, job: &str, report: &CaptureReport) {
        let now = self.clock.now();
        let mut current: Vec<String> = Vec::new();
        for fault in &report.table_faults {
            let key = format!("{job}/{}", fault.table);
            if contains_ignore_case(&current, &key) {
                continue;
            }
            current.push(key.clone());
            let slot = p
                .skipped_tables
                .iter()
                .position(|(k, _)| eq_ignore_case(k, &key));
            if let Some(i) = slot {
                let reported = p.skipped_tables[i].1;
                let since = now.unix_nanos() - reported.unix_nanos();
                if since < SKIPPED_TABLE_REPORT_INTERVAL.as_nanos() as i128 {
                    self.log.debug(
                        "Capture {Job}: table {Table} still skipped after a schema error",
                        &[Value::from(job), Value::from(&fault.table)],
                    );
                    continue;
                }
                p.skipped_tables[i].1 = now;
            } else {
                p.skipped_tables.push((key, now));
            }
            let args = [
                Value::from(job),
                Value::from(&fault.table),
                Value::from(codes::CAPTURE_TABLE_SKIPPED),
            ];
            if degrades_module(&self.deps.catalog, &fault.table) {
                self.log.error_ex(
                    fault.error.to_exception(),
                    "Capture {Job}: table {Table} skipped ({Code}) after a schema error; the other tables keep capturing and it is retried on the next run",
                    &args,
                );
            } else {
                // RT-2119: an optional table's skip is a warning, so it reaches no error-level
                // problem report and the release gate sees no new error fingerprint.
                self.log.warn_ex(
                    fault.error.to_exception(),
                    "Capture {Job}: optional table {Table} skipped ({Code}) after a schema error; the module stays healthy and it is retried on the next run",
                    &args,
                );
            }
        }
        // A run cut short by its deadline may not have reached a skipped table: no recovery claimed then.
        if !report.deadline_hit {
            let prefix = format!("{job}/");
            let mut i = 0;
            while i < p.skipped_tables.len() {
                let key = &p.skipped_tables[i].0;
                if key.starts_with(&prefix) && !contains_ignore_case(&current, key) {
                    let (key, _) = p.skipped_tables.remove(i);
                    self.log.warn(
                        "Capture {Job}: table {Table} reads again ({Code})",
                        &[
                            Value::from(job),
                            Value::from(&key[prefix.len()..]),
                            Value::from(codes::CAPTURE_TABLE_RECOVERED),
                        ],
                    );
                } else {
                    i += 1;
                }
            }
        }
        // An optional table (catalog `optional_on_site`) is skipped and logged above; only the
        // others mark the module (RT-2119: Awaken pda-sync degraded on 1.4.10 and 1.4.11).
        let mut keys: Vec<&str> = p
            .skipped_tables
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| {
                degrades_module(&self.deps.catalog, k.split_once('/').map_or(*k, |(_, t)| t))
            })
            .collect();
        if !keys.is_empty() {
            keys.sort_by_key(|k| k.to_uppercase());
            let mut detail = dl_json::Map::new();
            detail.insert("skipped_tables", keys.join(", "));
            self.status.failed(
                &CaptureFailureInfo::new(codes::SQL_SCHEMA_MISMATCH, Some(true)),
                Some(&detail),
            );
        }
    }

    /// Warns when the rejected rows or missing tables of a job change. A reject is logged
    /// as its table, count and per-rule counts: schema terms only.
    fn log_problem_changes(&self, p: &mut Problems, job: &str, report: &CaptureReport) {
        let mut groups: Vec<(String, Vec<&RejectedRow>)> = Vec::new();
        for r in &report.rejected {
            let k = format!("{job}/{}", r.table);
            match groups.iter_mut().find(|(g, _)| eq_ignore_case(g, &k)) {
                Some(g) => g.1.push(r),
                None => groups.push((k, vec![r])),
            }
        }
        for (k, rows) in &groups {
            let rules = rule_counts(rows.iter().copied());
            let seen = format!("{}|{rules}", rows.len());
            match p.rejected_seen.iter_mut().find(|(s, _)| s == k) {
                Some(slot) if slot.1 == seen => continue,
                Some(slot) => slot.1 = seen,
                None => p.rejected_seen.push((k.clone(), seen)),
            }
            self.log.warn(
                "Capture {Job}: {Count} rows of {Table} rejected by the mapper and not sent ({RejectRules})",
                &[
                    Value::from(job),
                    Value::from(rows.len()),
                    Value::from(&rows[0].table),
                    Value::from(rules),
                ],
            );
        }
        let prefix = format!("{job}/");
        p.rejected_seen.retain(|(k, _)| {
            !k.starts_with(&prefix) || groups.iter().any(|(g, _)| eq_ignore_case(g, k))
        });

        let missing = report.missing_tables.join(", ");
        let last = p
            .missing_seen
            .iter()
            .find(|(j, _)| j == job)
            .map_or("", |(_, m)| m.as_str());
        if last != missing {
            match p.missing_seen.iter_mut().find(|(j, _)| j == job) {
                Some(slot) => slot.1 = missing.clone(),
                None => p.missing_seen.push((job.to_owned(), missing.clone())),
            }
            // A table the catalog marks optional_on_site is expected to be absent on some SMILE builds
            // (RT-1381..1390): information only, never a warning.
            let unexpected = report.unexpected_missing_tables();
            let optional: Vec<String> = report
                .missing_tables
                .iter()
                .filter(|t| !unexpected.contains(t))
                .cloned()
                .collect();
            if !unexpected.is_empty() {
                self.log.warn(
                    "Capture {Job}: {Count} planned tables do not exist in SMILE_POS and are skipped: {MissingTables}",
                    &[
                        Value::from(job),
                        Value::from(unexpected.len()),
                        Value::from(unexpected.join(", ")),
                    ],
                );
            }
            if !optional.is_empty() {
                self.log.info(
                    "Capture {Job}: {Count} optional tables are not in this SMILE_POS build and are skipped: {MissingTables}",
                    &[
                        Value::from(job),
                        Value::from(optional.len()),
                        Value::from(optional.join(", ")),
                    ],
                );
            }
        }
    }
}
