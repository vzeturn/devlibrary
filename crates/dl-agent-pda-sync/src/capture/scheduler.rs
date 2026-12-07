//! Runs the capture jobs at their intervals on one thread (`Strategies/CaptureScheduler.cs`),
//! so POS Win never sees concurrent capture queries, pausing between cycles per
//! [`PollGovernor`]: the duty-cycle cap and exponential back-off when the source is busy.
//! Due times use the monotonic clock (C#: the injected `TimeProvider`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::engine::CaptureEngine;
use super::error::{CaptureError, Result};
use super::governor::{PollBudget, PollGovernor};
use super::open_ct_wake::OpenWakeTarget;
use super::options::CaptureOptions;
use super::pass_stats::PassTiming;
use super::report::{CaptureReport, TableFault};
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;
use crate::util::hop_clock::{self, PassStamp};

/// Name of the open-check job ([`CaptureScheduler::nudge_open_checks`]).
pub const OPEN_JOB: &str = "open";

/// Name of the safety-net scan of the masters Change Tracking reads (RT-1318 S10); the
/// job exists only when some table may be read by Change Tracking.
pub const CT_RESCAN_JOB: &str = "ct-rescan";

/// Name of the pass over just the open checks Change Tracking woke (RT-1318 S28); it is
/// no scheduled job, it runs when woken, at most at the open job's duty cycle.
pub const OPEN_WAKE_JOB: &str = "open-wake";

type JobFn = fn(&CaptureEngine, &Ctx) -> Result<CaptureReport>;

/// Called after every job run with its report, or with the busy error of a busy source,
/// and the pass's timing (RT-1318).
pub type Completed =
    Box<dyn Fn(&str, Option<&CaptureReport>, Option<&CaptureError>, &PassTiming) + Send + Sync>;

struct Job {
    name: &'static str,
    interval: Duration,
    run: JobFn,
    due: Instant,
    governor: PollGovernor,
    /// When the job's last pass ended (the open-check gap, RT-1318).
    last_end: Option<Instant>,
    /// The same moment as a hop stamp: the open job's next batches carry it as `t_seen`.
    last_end_stamp: Option<i64>,
}

/// The checks Change Tracking woke, waiting for their pass (RT-1318 S28).
#[derive(Default)]
struct Woken {
    checks: Vec<(String, RawValue)>,
    seen: Option<i64>,
}

#[derive(Default)]
struct Wake {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Wake {
    fn notify(&self) {
        *self.flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.cv.notify_all();
    }
}

/// The scheduler.
pub struct CaptureScheduler {
    engine: Arc<CaptureEngine>,
    options: CaptureOptions,
    open_nudged: AtomicBool,
    wake: Arc<Wake>,
    woken: Mutex<Woken>,
    wake_pending: AtomicBool,
    completed: Option<Completed>,
}

impl std::fmt::Debug for CaptureScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureScheduler").finish_non_exhaustive()
    }
}

impl CaptureScheduler {
    /// A scheduler of `engine`'s jobs.
    pub fn new(
        engine: Arc<CaptureEngine>,
        options: CaptureOptions,
        completed: Option<Completed>,
    ) -> CaptureScheduler {
        CaptureScheduler {
            engine,
            options,
            open_nudged: AtomicBool::new(false),
            wake: Arc::new(Wake::default()),
            woken: Mutex::new(Woken::default()),
            wake_pending: AtomicBool::new(false),
            completed,
        }
    }

    /// Makes the open-check job due now (ADR 0104 §4); it still runs on the scheduler's
    /// thread, after the job in flight.
    pub fn nudge_open_checks(&self) {
        self.open_nudged.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    /// [`Self::nudge_open_checks`] that also re-reads check `check_key` whatever its
    /// phase-1 signature says (RT-1309).
    pub fn nudge_open_check(&self, check_key: &str) {
        self.engine.force_open_check(check_key);
        self.nudge_open_checks();
    }

    /// Queues a pass over just `checks` (key text, `CheckNo` value) that Change Tracking saw
    /// change (RT-1318 S28). It runs as soon as the job in flight ended, unless the last
    /// such pass used up the open job's duty cycle; `seen` (the earliest kept) becomes the
    /// batches' `t_seen`.
    pub fn wake_open_checks(&self, checks: Vec<(String, RawValue)>, seen: Option<i64>) {
        if checks.is_empty() {
            return;
        }
        {
            let mut w = self.woken.lock().unwrap_or_else(PoisonError::into_inner);
            for (key, value) in checks {
                if !w.checks.iter().any(|(k, _)| *k == key) {
                    w.checks.push((key, value));
                }
            }
            w.seen = match (w.seen, seen) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        self.wake_pending.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    fn emit(
        &self,
        name: &str,
        report: Option<&CaptureReport>,
        busy: Option<&CaptureError>,
        timing: &PassTiming,
    ) {
        if let Some(c) = &self.completed {
            c(name, report, busy, timing);
        }
    }

    /// The names of the jobs [`Self::run`] runs, in list order; `ct-rescan` is one only
    /// when the engine has capture modes (RT-1318 S10).
    pub fn job_names(&self) -> Vec<&'static str> {
        self.jobs(Instant::now()).iter().map(|j| j.name).collect()
    }

    /// The jobs, all due at `now`.
    fn jobs(&self, now: Instant) -> Vec<Job> {
        let o = &self.options;
        let job = |name, interval, run: JobFn| Job {
            name,
            interval,
            run,
            due: now,
            governor: PollGovernor::new(o.budget),
            last_end: None,
            last_end_stamp: None,
        };
        let mut open = job(OPEN_JOB, o.open_interval, CaptureEngine::run_open_checks);
        open.governor = PollGovernor::new(PollBudget {
            max_duty_cycle: o.open_max_duty_cycle,
            ..o.budget
        });
        let mut jobs = vec![
            open,
            job(
                "ledger-tail",
                o.ledger_tail_interval,
                CaptureEngine::run_ledger_tail,
            ),
            job(
                "ledger-rescan",
                o.ledger_rescan_interval,
                CaptureEngine::run_ledger_rescan,
            ),
            job("masters", o.master_interval, CaptureEngine::run_masters),
            job(
                "ledger-load",
                o.ledger_rescan_interval,
                CaptureEngine::run_ledger_load_resume,
            ),
            job(
                "key-repair",
                o.master_interval,
                CaptureEngine::run_key_repairs,
            ),
        ];
        if self.engine.capture_modes().is_some() {
            // RT-1318 S10: the masters Change Tracking reads are scanned in full as rarely
            // as the ledger is rescanned.
            jobs.push(job(
                CT_RESCAN_JOB,
                o.ledger_rescan_interval,
                CaptureEngine::run_ct_rescan,
            ));
        }
        jobs
    }

    /// Runs until `ctx` is cancelled. Errors other than a busy source or a table schema
    /// failure end the loop.
    pub fn run(&self, ctx: &Ctx) -> Result<()> {
        let mut jobs = self.jobs(Instant::now());
        let wake = self.wake.clone();
        ctx.on_cancel(move || wake.notify());
        // RT-1318 S28: woken passes share the open job's duty cycle.
        let mut wake_governor = PollGovernor::new(PollBudget {
            max_duty_cycle: self.options.open_max_duty_cycle,
            ..self.options.budget
        });
        let mut wake_due = Instant::now();

        while !ctx.is_done() {
            if self.open_nudged.swap(false, Ordering::SeqCst) {
                jobs[0].due = Instant::now();
            }
            let woken = self.wake_pending.load(Ordering::SeqCst);
            if woken && Instant::now() >= wake_due {
                wake_due = self.run_wake(&mut wake_governor, ctx)?;
                continue;
            }
            // OrderBy(Due).First(): the earliest, first in list order on ties.
            let mut next = 0;
            for (i, j) in jobs.iter().enumerate() {
                if j.due < jobs[next].due {
                    next = i;
                }
            }
            let mut wait = jobs[next].due.saturating_duration_since(Instant::now());
            if woken {
                wait = wait.min(wake_due.saturating_duration_since(Instant::now()));
            }
            if !wait.is_zero() && self.wait_or_nudged(wait, !woken, ctx)? {
                continue;
            }
            if woken && Instant::now() >= wake_due {
                continue;
            }
            self.run_job(&mut jobs[next], ctx)?;
        }
        Err(CaptureError::cancelled())
    }

    /// The pass over the woken checks; returns when the next one may start.
    fn run_wake(&self, governor: &mut PollGovernor, ctx: &Ctx) -> Result<Instant> {
        self.wake_pending.store(false, Ordering::SeqCst);
        let woken = std::mem::take(&mut *self.woken.lock().unwrap_or_else(PoisonError::into_inner));
        if woken.checks.is_empty() {
            return Ok(Instant::now());
        }
        let started = Instant::now();
        let _pass = PassStamp::begin_seen(woken.seen);
        let values: Vec<RawValue> = woken.checks.into_iter().map(|(_, v)| v).collect();
        let outcome = self.engine.run_open_wake(&values, ctx);
        let timing = PassTiming {
            elapsed: started.elapsed(),
            gap: None,
        };
        let failed = self.finish(OPEN_WAKE_JOB, outcome, &timing, ctx)?;
        Ok(Instant::now()
            + wake_delay(
                governor,
                self.options.open_interval,
                started.elapsed(),
                failed,
            ))
    }

    /// Waits for `wait`; true when a nudge (or, with `watch_wake`, a Change Tracking wake)
    /// cut it short.
    fn wait_or_nudged(&self, wait: Duration, watch_wake: bool, ctx: &Ctx) -> Result<bool> {
        let end = Instant::now() + wait;
        let mut flag = self
            .wake
            .flag
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *flag = false;
        loop {
            if ctx.is_done() {
                return Err(CaptureError::cancelled());
            }
            if self.open_nudged.load(Ordering::SeqCst)
                || (watch_wake && self.wake_pending.load(Ordering::SeqCst))
            {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= end {
                return Ok(false);
            }
            let (f, _) = self
                .wake
                .cv
                .wait_timeout(flag, end - now)
                .unwrap_or_else(PoisonError::into_inner);
            flag = f;
            *flag = false;
        }
    }

    fn run_job(&self, job: &mut Job, ctx: &Ctx) -> Result<()> {
        let started = Instant::now();
        let open = job.name == OPEN_JOB;
        // RT-1318: the batches of this pass carry its start as `t_detected` and, for the
        // open job, the end of its previous pass as `t_seen` (S28).
        let _pass = PassStamp::begin_seen(if open { job.last_end_stamp } else { None });
        let gap = if open {
            job.last_end
                .map(|end| started.saturating_duration_since(end))
        } else {
            None
        };
        let outcome = (job.run)(&self.engine, ctx);
        job.last_end = Some(Instant::now());
        if open {
            job.last_end_stamp = hop_clock::now_field();
        }
        let timing = PassTiming {
            elapsed: started.elapsed(),
            gap,
        };
        let failed = self.finish(job.name, outcome, &timing, ctx)?;
        job.due = Instant::now()
            + job
                .governor
                .next_delay(job.interval, started.elapsed(), failed);
        Ok(())
    }

    /// Reports a pass's outcome; true when it failed in a way the job backs off from.
    fn finish(
        &self,
        name: &str,
        outcome: Result<CaptureReport>,
        timing: &PassTiming,
        ctx: &Ctx,
    ) -> Result<bool> {
        match outcome {
            Ok(report) => {
                self.emit(name, Some(&report), None, timing);
                Ok(false)
            }
            Err(e) if e.is_busy() => {
                self.emit(name, None, Some(&e), timing);
                Ok(true)
            }
            Err(e) if !ctx.is_done() && e.is_schema_fault() => {
                // A schema failure outside a per-table guard: this job is skipped and
                // backs off, the other jobs keep running (AD1).
                let mut report = CaptureReport::new();
                report.table_faults.push(TableFault {
                    table: e.table_of().unwrap_or(name).to_owned(),
                    error: e,
                });
                self.emit(name, Some(&report), None, timing);
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }
}

/// The pause after a woken pass of `elapsed`: the open job's duty cycle after a pass that
/// worked; after a failed or busy one, the governor's back-off from the open job's interval
/// (doubling per failure in a row, capped at the budget's `max_backoff`), so a busy source
/// is never hammered by Change Tracking wakes (RT-1318 S28).
pub fn wake_delay(
    governor: &mut PollGovernor,
    open_interval: Duration,
    elapsed: Duration,
    failed: bool,
) -> Duration {
    let interval = if failed {
        open_interval
    } else {
        Duration::ZERO
    };
    governor.next_delay(interval, elapsed, failed)
}

impl OpenWakeTarget for CaptureScheduler {
    fn wake_checks(&self, checks: Vec<(String, RawValue)>, seen: Option<i64>) {
        self.wake_open_checks(checks, seen);
    }

    fn wake_all(&self) {
        self.nudge_open_checks();
    }
}
