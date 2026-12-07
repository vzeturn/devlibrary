//! The open-wake pass (RT-1318 L1): the checks a Change Tracking wake named
//! ([`super::super::open_ct_wake`]) are re-read and emitted at once, without the phase-1
//! signatures of every open check. The pass only adds: a check it does not find is left to
//! the polling pass (which tombstones vanished checks), it never touches the miss counters
//! or the remembered signatures, and what it emits goes through the same stabilise, diff,
//! echo suppression and `$open` shadow as a polled check.

use std::time::Instant;

use super::{CheckState, OPEN_TABLE, OpenCheckCapture, lap};
use crate::capture::error::Result;
use crate::capture::open_ct_wake::WokenCheck;
use crate::capture::plan::PlanTable;
use crate::capture::report::CaptureReport;
use crate::util::ctx::Ctx;

impl OpenCheckCapture<'_> {
    /// Re-reads `woken` over `plans` and emits the checks whose hash differs from the
    /// `$open` shadow. Each emitted check reports the time from its wake to the emit.
    pub fn run_woken(
        &self,
        plans: &[PlanTable],
        woken: &[WokenCheck],
        ctx: &Ctx,
    ) -> Result<CaptureReport> {
        let mut report = CaptureReport::new();
        if woken.is_empty() {
            return Ok(report);
        }
        let mut tables: Vec<&PlanTable> = Vec::new();
        for p in plans {
            if self.cx.exists(p.name(), ctx)? {
                tables.push(p);
            } else {
                report.table_missing(p.name(), p.table.optional_on_site);
            }
        }
        if tables.is_empty() {
            return Ok(report);
        }
        let mut clock = Instant::now();
        let mut accepted: Vec<(CheckState, Instant)> = Vec::new();
        for w in woken {
            if accepted.iter().any(|(c, _)| c.key == w.key) {
                continue;
            }
            let mut one = self.read(&tables, Some(&w.value), &mut report, ctx)?;
            let Some(check) = one.take(&w.key) else {
                continue;
            };
            let known = self
                .cx
                .state
                .get_shadow_entries(OPEN_TABLE, &check.key, ctx)?
                .into_iter()
                .find(|e| e.key == check.key)
                .map(|e| e.hash);
            if known.as_deref() == Some(check.hash.as_str()) {
                continue;
            }
            match self.stabilize(&tables, &check, &mut report, ctx)? {
                Some(stable) => accepted.push((stable, w.at)),
                None => report.unstable_checks_deferred += 1,
            }
        }
        lap(&mut report, "wake_read", &mut clock);
        if accepted.is_empty() {
            return Ok(report);
        }
        let (checks, woken_at): (Vec<CheckState>, Vec<Instant>) = accepted.into_iter().unzip();
        self.emit(&tables, &checks, &[], &mut report, ctx)?;
        lap(&mut report, "wake_emit", &mut clock);
        let done = Instant::now();
        report.open_checks_emitted = i32::try_from(checks.len()).unwrap_or(i32::MAX);
        report.open_wake_emits = woken_at
            .into_iter()
            .map(|at| done.saturating_duration_since(at))
            .collect();
        Ok(report)
    }
}
