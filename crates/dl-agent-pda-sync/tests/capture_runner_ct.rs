//! RT-1318 S10: with `capture.change_tracking` on, the runner reads a tracked master by
//! Change Tracking on its own thread beside the scheduler, and that thread stops with the
//! runner.

mod capture_runner_support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use capture_runner_support::*;
use dl_agent_pda_sync::capture::ct_reader::version_cursor;
use dl_agent_pda_sync::capture::{
    BatchStore, CaptureModeSettings, CaptureRunnerDependencies, CaptureSource, CaptureState,
    ChangeTrackingDependencies, CtChange, CtOp, CtPort, CtQuery, InMemoryCaptureState, Result,
    SqlCaptureRunner, StateCommit, StateFactory, VendorRow,
};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::mapping::RawValue;
use dl_agent_pda_sync::outbox::BlobEnqueueResult;
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;

const CT_JOB: &str = "change-tracking";

/// A database whose Change Tracking tracks `CGGroup` (key `CGGroupCode`) since version 0.
#[derive(Default)]
struct FakeCt {
    current: Mutex<i64>,
    changes: Mutex<Vec<CtChange>>,
    calls: Mutex<usize>,
}

impl FakeCt {
    fn calls(&self) -> usize {
        *lock(&self.calls)
    }

    fn called(&self) {
        *lock(&self.calls) += 1;
    }
}

impl CtPort for FakeCt {
    fn current_version(&self, _ctx: &Ctx) -> Result<Option<i64>> {
        self.called();
        Ok(Some(*lock(&self.current)))
    }

    fn min_valid_version(&self, table: &str, _ctx: &Ctx) -> Result<Option<i64>> {
        self.called();
        Ok((table == "CGGroup").then_some(0))
    }

    fn primary_key(&self, table: &str, _ctx: &Ctx) -> Result<Vec<String>> {
        self.called();
        Ok(if table == "CGGroup" {
            vec!["CGGroupCode".to_owned()]
        } else {
            Vec::new()
        })
    }

    fn changes(&self, q: &CtQuery, _ctx: &Ctx) -> Result<Vec<CtChange>> {
        self.called();
        let mut found: Vec<CtChange> = lock(&self.changes)
            .iter()
            .filter(|c| q.table == "CGGroup" && c.version > q.after && c.version <= q.upto)
            .cloned()
            .collect();
        found.sort_by_key(|c| c.version);
        if let Some(n) = q.limit {
            found.truncate(n);
        }
        Ok(found)
    }
}

fn group(code: &str) -> VendorRow {
    row(&[("CGGroupCode", RawValue::from(code))])
}

/// A runner over `site` and `state` with Change Tracking on for `CGGroup`.
fn runner(site: &Arc<FakeVendorSource>, state: StateFactory, ct: &Arc<FakeCt>) -> SqlCaptureRunner {
    let site = site.clone();
    let ct = ct.clone();
    SqlCaptureRunner::new(
        CaptureRunnerDependencies {
            source: Arc::new(move || Ok(site.clone() as Arc<dyn CaptureSource>)),
            state,
            blobs: Arc::new(RecordingBlobStore::new(BlobEnqueueResult::Queued)),
            catalog: catalog(),
            agent_id: "agent-test".into(),
            site_time_zone: utc_zone(),
            timings: fast_timings(),
            upload_wake: None,
            change_tracking: Some(ChangeTrackingDependencies {
                settings: CaptureModeSettings {
                    change_tracking: true,
                    tables: vec!["CGGroup".to_owned()],
                    retry_after: Duration::from_millis(50),
                },
                port: Arc::new(move || Ok(ct.clone() as Arc<dyn CtPort>)),
            }),
            pass_stats: Arc::default(),
        },
        fast_retry(),
        SystemClock::shared(),
        &Logger::none(),
    )
    .unwrap()
}

#[test]
fn a_tracked_master_is_read_on_the_reader_thread_which_stops_with_the_runner() {
    let site = site();
    site.add("CGGroup", vec![group("G1")]);
    // `CGGroup` was read up to version 5 before (no resync on this start).
    let state: Arc<dyn CaptureState> = Arc::new(InMemoryCaptureState::new());
    let mut commit = StateCommit::default();
    commit
        .cursors
        .insert(version_cursor("CGGroup"), Some("5".to_owned()));
    state.commit(&commit, &Ctx::background()).unwrap();
    let ct = Arc::new(FakeCt::default());
    *lock(&ct.current) = 5;
    let runner = runner(&site, Arc::new(move || Ok(state.clone())), &ct);
    let queue = Arc::new(MemoryBatchStore::default());
    let run = RunningCapture::start(
        &runner,
        queue.clone() as Arc<dyn BatchStore>,
        Arc::new(FakeRuntimeConfig::new(fast_config())),
    );
    run.until(
        || !queue.rows("CGGroup").is_empty(),
        "the initial load of CGGroup",
    );
    run.until(|| ct.calls() > 0, "the reader thread asks Change Tracking");

    // G2 exists only in Change Tracking: only the reader can send it.
    lock(&ct.changes).push(CtChange {
        version: 6,
        op: CtOp::Insert,
        key: group("G2"),
        row: Some(group("G2")),
    });
    *lock(&ct.current) = 6;
    run.until(
        || {
            queue
                .rows("CGGroup")
                .iter()
                .any(|r| format!("{r:?}").contains("G2"))
        },
        "G2 read by Change Tracking",
    );
    run.until(
        || runner.status().runs(CT_JOB) > 0,
        "the cycle reported as a job",
    );

    run.stop();
    let after_stop = ct.calls();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        ct.calls(),
        after_stop,
        "the reader thread stopped with the runner"
    );
}
