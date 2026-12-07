//! Per-job capture pass timings for the heartbeat metrics (RT-1318): how long each
//! scheduler pass takes and, for the open-check job, the gap from the end of one pass to
//! the start of the next ([`super::governor::PollGovernor`] and the serial scheduler both
//! stretch it). Each series keeps its last [`WINDOW`] samples; the count is every pass
//! since start-up. Shared between the capture runner and the module's metrics publisher.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dl_json::{Map, Value};

use super::report::CaptureReport;
use super::scheduler::{OPEN_JOB, OPEN_WAKE_JOB};

/// Samples kept per series.
pub const WINDOW: usize = 64;

/// Metric key of the per-job pass durations: `{job: {p50, p95, max, count}}` in ms.
pub const PASS_METRIC: &str = "capture_pass_ms";

/// Metric key of the open-check job's gap between passes: `{p50, p95, count}` in ms.
pub const OPEN_GAP_METRIC: &str = "capture_open_gap_ms";

/// Metric key of the open-check pass broken down by phase:
/// `{phase: {p50, p95, max, count}}` in ms.
pub const OPEN_PHASE_METRIC: &str = "capture_open_phase_ms";

/// Metric key of the initial load's progress while a first pass is slow: the finished
/// share (0..=100) of the ledger phase being loaded. Absent when no load is running late.
pub const SNAPSHOT_PROGRESS_METRIC: &str = "capture_snapshot_progress_pct";

/// Metric key of the open-check Change Tracking wake (RT-1318 L1): `{wakes, woken_emits,
/// polled_detections, p50, p95, max, count}`, the percentiles over the wake-to-emit time in
/// ms of the woken checks emitted. Absent until a first wake (`Agent:Capture:OpenCtWake`).
pub const OPEN_WAKE_METRIC: &str = "capture_open_wake";

/// The timing of one scheduler pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassTiming {
    /// How long the pass ran.
    pub elapsed: Duration,
    /// From the end of the job's previous pass to the start of this one; only the
    /// open-check job has it, and only from its second pass on.
    pub gap: Option<Duration>,
}

/// The summary of a series, durations in ms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    /// Median of the window (nearest rank).
    pub p50: f64,
    /// 95th percentile of the window (nearest rank).
    pub p95: f64,
    /// Longest sample of the window.
    pub max: f64,
    /// Samples recorded since start-up.
    pub count: u64,
}

/// The last [`WINDOW`] samples of one series, in microseconds.
#[derive(Debug, Default, Clone)]
pub struct Window {
    samples: VecDeque<u64>,
    count: u64,
}

impl Window {
    /// Adds `d`, dropping the oldest sample past [`WINDOW`].
    pub fn push(&mut self, d: Duration) {
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples
            .push_back(u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
        self.count += 1;
    }

    /// The summary of the window; `None` before the first sample.
    pub fn summary(&self) -> Option<Summary> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<u64> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        Some(Summary {
            p50: ms(nearest_rank(&sorted, 50)),
            p95: ms(nearest_rank(&sorted, 95)),
            max: ms(sorted[sorted.len() - 1]),
            count: self.count,
        })
    }
}

/// The `pct`th percentile of non-empty `sorted` by nearest rank.
fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    sorted[rank - 1]
}

/// Microseconds as ms with one decimal.
fn ms(micros: u64) -> f64 {
    (micros as f64 / 100.0).round() / 10.0
}

#[derive(Debug, Default)]
struct Inner {
    passes: BTreeMap<String, Window>,
    open_gap: Window,
    open_phases: BTreeMap<String, Window>,
    snapshot_progress_pct: Option<i32>,
    /// Checks Change Tracking woke.
    open_wakes: u64,
    /// Checks the open job's polling emitted.
    open_polled: u64,
    /// Wake-to-emit of each woken check emitted.
    open_wake_emit: Window,
}

/// Thread-safe pass timings of every scheduler job.
#[derive(Debug, Default)]
pub struct PassStats {
    inner: Mutex<Inner>,
}

impl PassStats {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a pass of `job`; its gap counts only for the open-check job.
    pub fn record(&self, job: &str, timing: &PassTiming) {
        let mut inner = self.lock();
        inner
            .passes
            .entry(job.to_owned())
            .or_default()
            .push(timing.elapsed);
        if job == OPEN_JOB
            && let Some(gap) = timing.gap
        {
            inner.open_gap.push(gap);
        }
    }

    /// Counts `checks` woken by Change Tracking (RT-1318 L1).
    pub fn record_wakes(&self, checks: usize) {
        self.lock().open_wakes += u64::try_from(checks).unwrap_or(u64::MAX);
    }

    /// Records which open checks a pass emitted: polled ones for the open job, woken ones
    /// (with their wake-to-emit time) for the open-wake job.
    pub fn record_open(&self, job: &str, report: &CaptureReport) {
        let mut inner = self.lock();
        if job == OPEN_JOB {
            inner.open_polled += u64::try_from(report.open_checks_emitted.max(0)).unwrap_or(0);
        } else if job == OPEN_WAKE_JOB {
            for d in &report.open_wake_emits {
                inner.open_wake_emit.push(*d);
            }
        }
    }

    /// Sets (or, with `None`, clears) the initial load's progress metric.
    pub fn set_snapshot_progress(&self, pct: Option<i32>) {
        self.lock().snapshot_progress_pct = pct;
    }

    /// Records the phase times of one open-check pass.
    pub fn record_phases(&self, phases: &BTreeMap<String, Duration>) {
        let mut inner = self.lock();
        for (name, d) in phases {
            inner.open_phases.entry(name.clone()).or_default().push(*d);
        }
    }

    /// The pass summary of `job`; `None` before its first pass.
    pub fn pass(&self, job: &str) -> Option<Summary> {
        self.lock().passes.get(job).and_then(Window::summary)
    }

    /// The open-check gap summary; `None` before the second open-check pass.
    pub fn open_gap(&self) -> Option<Summary> {
        self.lock().open_gap.summary()
    }

    /// The heartbeat metrics: [`PASS_METRIC`] once a job has run, [`OPEN_GAP_METRIC`]
    /// once the open-check job has a gap, [`OPEN_PHASE_METRIC`] once it reported phases.
    pub fn metrics(&self) -> Vec<(String, Value)> {
        let inner = self.lock();
        let mut out = Vec::new();
        let passes = series(&inner.passes);
        if !passes.is_empty() {
            out.push((PASS_METRIC.to_owned(), Value::from(passes)));
        }
        if let Some(s) = inner.open_gap.summary() {
            let mut m = Map::new();
            m.insert("p50", s.p50);
            m.insert("p95", s.p95);
            m.insert("count", s.count);
            out.push((OPEN_GAP_METRIC.to_owned(), Value::from(m)));
        }
        let phases = series(&inner.open_phases);
        if !phases.is_empty() {
            out.push((OPEN_PHASE_METRIC.to_owned(), Value::from(phases)));
        }
        if inner.open_wakes > 0 {
            let mut m = Map::new();
            m.insert("wakes", inner.open_wakes);
            m.insert("woken_emits", inner.open_wake_emit.count);
            m.insert("polled_detections", inner.open_polled);
            if let Some(s) = inner.open_wake_emit.summary() {
                m.insert("p50", s.p50);
                m.insert("p95", s.p95);
                m.insert("max", s.max);
                m.insert("count", s.count);
            }
            out.push((OPEN_WAKE_METRIC.to_owned(), Value::from(m)));
        }
        if let Some(pct) = inner.snapshot_progress_pct {
            out.push((SNAPSHOT_PROGRESS_METRIC.to_owned(), Value::from(pct)));
        }
        out
    }
}

/// `{name: {p50, p95, max, count}}` of every series that has a sample.
fn series(windows: &BTreeMap<String, Window>) -> Map {
    let mut out = Map::new();
    for (name, w) in windows {
        if let Some(s) = w.summary() {
            let mut m = Map::new();
            m.insert("p50", s.p50);
            m.insert("p95", s.p95);
            m.insert("max", s.max);
            m.insert("count", s.count);
            out.insert(name.clone(), m);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms_d(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn percentiles_are_nearest_rank_over_the_window() {
        let mut w = Window::default();
        assert_eq!(w.summary(), None);
        for n in 1..=100 {
            w.push(ms_d(n));
        }
        // The window holds the last 64: 37..=100 ms.
        let s = w.summary().unwrap();
        assert_eq!(s.count, 100);
        assert_eq!(s.max, 100.0);
        assert_eq!(s.p50, 68.0);
        assert_eq!(s.p95, 97.0);
    }

    #[test]
    fn one_sample_is_every_percentile_and_sub_ms_keeps_a_decimal() {
        let mut w = Window::default();
        w.push(Duration::from_micros(1_250));
        let s = w.summary().unwrap();
        assert_eq!((s.p50, s.p95, s.max, s.count), (1.3, 1.3, 1.3, 1));
    }

    #[test]
    fn open_phases_are_summarised_per_name() {
        let stats = PassStats::default();
        stats.record_phases(&BTreeMap::from([("read".to_owned(), ms_d(7))]));
        stats.record_phases(&BTreeMap::new());
        let m = stats.metrics();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, OPEN_PHASE_METRIC);
        assert_eq!(
            dl_json::to_string(&m[0].1),
            r#"{"read":{"p50":7,"p95":7,"max":7,"count":1}}"#
        );
    }

    #[test]
    fn the_open_wake_metric_appears_with_the_first_wake_and_counts_both_paths() {
        let stats = PassStats::default();
        let polled = CaptureReport {
            open_checks_emitted: 2,
            ..CaptureReport::default()
        };
        stats.record_open(OPEN_JOB, &polled);
        assert!(stats.metrics().is_empty(), "flag off: no wake, no metric");
        stats.record_wakes(3);
        let woken = CaptureReport {
            open_checks_emitted: 1,
            open_wake_emits: vec![ms_d(25)],
            ..CaptureReport::default()
        };
        stats.record_open(OPEN_WAKE_JOB, &woken);
        let m = stats.metrics();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, OPEN_WAKE_METRIC);
        assert_eq!(
            dl_json::to_string(&m[0].1),
            r#"{"wakes":3,"woken_emits":1,"polled_detections":2,"p50":25,"p95":25,"max":25,"count":1}"#
        );
    }

    #[test]
    fn the_snapshot_progress_is_a_metric_only_while_set() {
        let stats = PassStats::default();
        stats.set_snapshot_progress(Some(40));
        let m = stats.metrics();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, SNAPSHOT_PROGRESS_METRIC);
        assert_eq!(dl_json::to_string(&m[0].1), "40");
        stats.set_snapshot_progress(None);
        assert!(stats.metrics().is_empty());
    }

    #[test]
    fn only_the_open_job_records_a_gap_and_metrics_are_objects_per_job() {
        let stats = PassStats::default();
        assert!(stats.metrics().is_empty());
        let t = |e: u64, g: Option<u64>| PassTiming {
            elapsed: ms_d(e),
            gap: g.map(ms_d),
        };
        stats.record(OPEN_JOB, &t(10, None));
        stats.record(OPEN_JOB, &t(30, Some(400)));
        stats.record("masters", &t(200, Some(5)));
        assert_eq!(stats.open_gap().unwrap().count, 1);
        assert_eq!(stats.pass(OPEN_JOB).unwrap().max, 30.0);
        let m = stats.metrics();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].0, PASS_METRIC);
        assert_eq!(
            dl_json::to_string(&m[0].1),
            r#"{"masters":{"p50":200,"p95":200,"max":200,"count":1},"open":{"p50":10,"p95":30,"max":30,"count":2}}"#
        );
        assert_eq!(m[1].0, OPEN_GAP_METRIC);
        assert_eq!(
            dl_json::to_string(&m[1].1),
            r#"{"p50":400,"p95":400,"count":1}"#
        );
    }
}
