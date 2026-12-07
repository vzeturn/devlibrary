//! The scheduled part of a capture session (moved out of [`super`] in RT-1318 S10): the
//! scheduler on the session thread and, when a table may be read by Change Tracking, the
//! [`CtReader`] on its own thread beside it. Both stop with the session's context.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::{ConfigKey, Shared, lock, restart_reason};
use crate::capture::ct_reader::{CtEvent, CtReader};
use crate::capture::ct_wiring::StreamResync;
use crate::capture::engine::CaptureEngine;
use crate::capture::error::{CaptureError, Result};
use crate::capture::failure::classify;
use crate::capture::modes::{CaptureModeSettings, CaptureModes};
use crate::capture::open_ct_wake::{OpenCtWake, OpenWake};
use crate::capture::options::CaptureOptions;
use crate::capture::scheduler::{self, CaptureScheduler};
use crate::capture::sinks_bridge::{BatchStore, RuntimeConfigSource};
use crate::reporting::log::{Logger, Value};
use crate::util::ctx::Ctx;

/// The job name Change Tracking cycles are reported under.
pub const CHANGE_TRACKING_JOB: &str = "change-tracking";

/// How often a cycle failure in a row is logged again (the first always is).
const CYCLE_FAILURE_LOG_EVERY: u32 = 100;

/// The running reader thread of a session.
struct ReaderThread {
    ctx: Ctx,
    handle: JoinHandle<()>,
}

impl ReaderThread {
    /// Cancels the reader and waits for it; a panic is logged, never swallowed.
    fn stop(self, log: &Logger) {
        self.ctx.cancel();
        if self.handle.join().is_err() {
            log.error(
                "Change Tracking reader panicked; its tables were polled from then on",
                &[],
            );
        }
    }
}

/// Puts every table back on polling when the reader thread ends, a panic included.
struct PollOnExit(Arc<CaptureModes>);

impl Drop for PollOnExit {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Shared {
    pub(super) fn schedule(
        self: &Arc<Self>,
        engine: &Arc<CaptureEngine>,
        options: &CaptureOptions,
        queue: &Arc<dyn BatchStore>,
        config: &Arc<dyn RuntimeConfigSource>,
        key: &ConfigKey,
        ctx: &Ctx,
    ) -> Result<()> {
        let session = ctx.child();
        let restart: Arc<Mutex<Option<&'static str>>> = Arc::default();
        let restart_error: Arc<Mutex<Option<CaptureError>>> = Arc::default();
        let completed: scheduler::Completed = {
            let me = self.clone();
            let queue = queue.clone();
            let config = config.clone();
            let key = key.clone();
            let session = session.clone();
            let restart = restart.clone();
            let restart_error = restart_error.clone();
            Box::new(move |job, report, busy, timing| {
                me.deps.pass_stats.record(job, timing);
                if let Some(r) = report {
                    me.deps.pass_stats.record_phases(&r.open_phases);
                    me.deps.pass_stats.record_open(job, r);
                }
                me.on_job_completed(job, report, busy, None);
                // RT-1309: an open run that queued batches wakes the uploader too (`|`: the
                // nudge is always taken).
                let queued = report.is_some_and(|r| r.batches > 0);
                if ((job == scheduler::OPEN_JOB && (me.take_open_nudge() | queued))
                    || (job == scheduler::OPEN_WAKE_JOB && queued))
                    && let Some(w) = &me.deps.upload_wake
                {
                    w.pulse();
                }
                let mut r = lock(&restart);
                if r.is_none() {
                    match restart_reason(&*queue, &*config, &key) {
                        Ok(reason) => *r = reason,
                        Err(e) => {
                            // C#: the handler's exception ends the scheduler (and the session).
                            *r = Some("");
                            *lock(&restart_error) = Some(e);
                        }
                    }
                }
                if r.is_some() {
                    session.cancel();
                }
            })
        };
        let scheduler = Arc::new(CaptureScheduler::new(
            engine.clone(),
            options.clone(),
            Some(completed),
        ));
        *lock(&self.scheduler) = Some(scheduler.clone());
        // RT-1318 S10: the Change Tracking reader runs on its own thread beside the scheduler.
        let reader = self.start_change_tracking(engine, queue, &session);
        let result = scheduler.run(&session);
        if let Some(r) = reader {
            r.stop(&self.log);
        }
        {
            let mut slot = lock(&self.scheduler);
            if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &scheduler)) {
                *slot = None;
            }
        }
        // Break the cycle scheduler -> callback -> session before returning.
        drop(scheduler);
        if let Some(e) = lock(&restart_error).take() {
            return Err(e);
        }
        let restart = *lock(&restart);
        match result {
            // The handler cancelled the session to rebuild it; logged below.
            Err(e) if e.is_cancelled() && restart.is_some() && !ctx.is_done() => {}
            Err(e) => return Err(e),
            Ok(()) => {}
        }
        if let Some(reason) = restart
            && !ctx.is_done()
        {
            self.log
                .info("Capture session restarts: {Reason}", &[Value::from(reason)]);
        }
        Ok(())
    }

    fn take_open_nudge(&self) -> bool {
        let mut left = self.open_nudges.load(Ordering::SeqCst);
        while left > 0 {
            match self.open_nudges.compare_exchange(
                left,
                left - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }

    /// The capture mode settings of this agent (flag off without Change Tracking).
    pub(super) fn ct_settings(&self) -> CaptureModeSettings {
        self.deps
            .change_tracking
            .as_ref()
            .map(|c| c.settings.clone())
            .unwrap_or_default()
    }

    /// Starts the reader when the engine has capture modes. A port that cannot be built or
    /// a thread that cannot start is logged and leaves every table on polling.
    fn start_change_tracking(
        self: &Arc<Self>,
        engine: &Arc<CaptureEngine>,
        queue: &Arc<dyn BatchStore>,
        session: &Ctx,
    ) -> Option<ReaderThread> {
        let modes = engine.capture_modes()?.clone();
        let deps = self.deps.change_tracking.as_ref()?;
        let port = match (deps.port)() {
            Ok(p) => p,
            Err(e) => {
                modes.stop();
                self.log.error_ex(
                    e.to_exception(),
                    "Change Tracking is off for this capture session ({Code}); every table is polled",
                    &[Value::from(&classify(&e).code)],
                );
                return None;
            }
        };
        self.log.info(
            "Change Tracking may read {Count} tables: {Tables}",
            &[
                Value::from(modes.tables().len()),
                Value::from(modes.tables().join(", ")),
            ],
        );
        let reader = CtReader::new(
            true,
            port,
            Arc::new(StreamResync::new(queue.clone())),
            modes.tables().to_vec(),
        )
        .with_idle_wait(deps.settings.retry_after);
        let reader = if deps.settings.open_ct_wake {
            self.log.info(
                "Change Tracking wakes the open-check pass (Agent:Capture:OpenCtWake)",
                &[],
            );
            let me = self.clone();
            reader.with_open_wake(OpenCtWake::new(Arc::new(move |wake: OpenWake| {
                me.deps.pass_stats.record_wakes(wake.checks.len());
                if let Some(s) = lock(&me.scheduler).clone() {
                    s.wake_open_checks(wake);
                }
            })))
        } else {
            reader
        };
        let ctx = session.child();
        let (me, engine, run_ctx) = (self.clone(), engine.clone(), ctx.clone());
        let guard = PollOnExit(modes.clone());
        let spawned = std::thread::Builder::new()
            .name("capture-ct".to_owned())
            .spawn(move || {
                let _poll_on_exit = guard;
                reader.run(&engine, &run_ctx, &mut |event| me.on_ct_event(event));
            });
        match spawned {
            Ok(handle) => Some(ReaderThread { ctx, handle }),
            Err(e) => {
                modes.stop();
                self.log.error(
                    "Change Tracking reader thread did not start; every table is polled: {Error}",
                    &[Value::from(e.to_string())],
                );
                None
            }
        }
    }

    /// Logs what the reader reports, structured; a cycle that read something is reported
    /// like a scheduler job.
    fn on_ct_event(&self, event: CtEvent<'_>) {
        match event {
            CtEvent::TableFailed { table, error } => self.log.warn(
                "Change Tracking read of {Table} failed with {Code}; the table is polled until its retry: {Error}",
                &[
                    Value::from(table),
                    Value::from(&classify(error).code),
                    Value::from(&error.message),
                ],
            ),
            CtEvent::CycleFailed { error, failures } => {
                if failures == 1 || failures % CYCLE_FAILURE_LOG_EVERY == 0 {
                    self.log.warn(
                        "Change Tracking cycle failed with {Code} ({Failures} in a row); its tables are polled until the retry: {Error}",
                        &[
                            Value::from(&classify(error).code),
                            Value::from(failures),
                            Value::from(&error.message),
                        ],
                    );
                }
            }
            CtEvent::Cycle(cycle) => {
                for (table, mode) in &cycle.mode_changes {
                    self.log.info(
                        "Capture mode of {Table}: {Mode}",
                        &[Value::from(table), Value::from(mode.as_str())],
                    );
                }
                for table in &cycle.wake_skipped {
                    self.log.info(
                        "Change Tracking does not wake the open checks of {Table} (no primary key or not tracked); it stays polled",
                        &[Value::from(table)],
                    );
                }
                for table in &cycle.baselined {
                    self.log.info(
                        "Change Tracking starts {Table} at the current version: its rows were already sent, no resync",
                        &[Value::from(table)],
                    );
                }
                for table in &cycle.fallbacks {
                    self.log.info(
                        "Change Tracking asked for a full resync of {Table}",
                        &[Value::from(table)],
                    );
                }
                if cycle.moved {
                    self.on_job_completed(CHANGE_TRACKING_JOB, Some(&cycle.report), None, None);
                }
            }
        }
    }
}
