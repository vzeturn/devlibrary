//! RT-1318 S28: Change Tracking wakes an immediate pass over just the changed open check;
//! the `$open` shadow and the polling job stay the source of truth, a table that is not
//! tracked or has no primary key stays polled only, and with the flag off nothing changes.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::ct_reader::CtOp;
use super::ct_test_support::{FakeCt, key, lock};
use super::open_ct_wake::{
    DATABASE_OFF, NO_PRIMARY_KEY, NOT_TRACKED, OpenCtWake, OpenWakeTarget, READ_FAILED,
    WAKE_MAX_CHANGES, WakeTable,
};
use super::scheduler::{CaptureScheduler, OPEN_JOB, OPEN_WAKE_JOB};
use super::test_support::*;
use crate::capture::runner::{CaptureTimings, options_for};
use crate::config::RuntimeConfig;
use crate::contracts::TimeZone;
use crate::contracts::mapping::RawValue;
use crate::util::hop_clock::PassStamp;

fn tables() -> Vec<WakeTable> {
    ["TmpInvoice", "TmpTrn"]
        .iter()
        .map(|t| WakeTable {
            name: (*t).to_owned(),
            check_column: "CheckNo".to_owned(),
            exclude: Vec::new(),
            bytes: Vec::new(),
        })
        .collect()
}

/// TmpInvoice keyed by CheckNo, TmpTrn by TrnSeq, both tracked, at version 10.
fn tracked() -> Arc<FakeCt> {
    let ct = Arc::new(FakeCt::default());
    ct.track("TmpInvoice", &["CheckNo"], 0)
        .track("TmpTrn", &["TrnSeq"], 0)
        .at(10);
    ct
}

fn wake(ct: &Arc<FakeCt>, retry: Duration) -> OpenCtWake {
    OpenCtWake::new(ct.clone(), tables(), retry)
}

fn line(seq: i32, check: i32) -> super::source::VendorRow {
    row(&[
        ("TrnSeq", RawValue::I32(seq)),
        ("CheckNo", RawValue::I32(check)),
        ("ItemPrice", dec("1000")),
    ])
}

/// Two cycles (one per table, round-robin), their checks and whole-pass flag merged.
fn both(w: &OpenCtWake) -> (Vec<(String, RawValue)>, bool) {
    let (a, b) = (w.cycle(&bg()).unwrap(), w.cycle(&bg()).unwrap());
    let mut checks = a.checks;
    checks.extend(b.checks);
    (checks, a.whole_pass || b.whole_pass)
}

fn changes_read(ct: &FakeCt) -> usize {
    ct.calls()
        .iter()
        .filter(|c| c.starts_with("changes:"))
        .count()
}

#[test]
fn a_ct_change_on_a_tracked_open_table_wakes_just_that_check() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    let first = w.cycle(&bg()).unwrap();
    assert_eq!(first.watched, vec!["TmpInvoice", "TmpTrn"]);
    assert!(
        first.checks.is_empty() && !first.whole_pass,
        "older changes are the poll's"
    );
    assert_eq!(changes_read(&ct), 0);

    ct.change(
        "TmpTrn",
        11,
        CtOp::Update,
        key("TrnSeq", RawValue::I32(703)),
        Some(line(703, 7)),
    );
    ct.change(
        "TmpTrn",
        11,
        CtOp::Insert,
        key("TrnSeq", RawValue::I32(704)),
        Some(line(704, 7)),
    );
    ct.at(11);
    // Round-robin: the first watched table (TmpInvoice, unchanged) is read first.
    let other = w.cycle(&bg()).unwrap();
    assert!(other.checks.is_empty() && !other.whole_pass);
    assert_eq!(changes_read(&ct), 1);
    let moved = w.cycle(&bg()).unwrap();
    assert_eq!(moved.current_version, Some(11));
    assert_eq!(
        moved.checks,
        vec![("7".to_owned(), RawValue::I32(7))],
        "once per check"
    );
    assert!(!moved.whole_pass);
    assert!(moved.seen.is_some());
    let q = ct
        .queries()
        .into_iter()
        .find(|q| q.table == "TmpTrn")
        .unwrap();
    assert_eq!(
        (q.after, q.upto, q.limit),
        (10, 11, Some(WAKE_MAX_CHANGES + 1))
    );
    assert_eq!(q.key_columns, vec!["TrnSeq"]);

    // Nothing moved: no read at all.
    let reads = changes_read(&ct);
    let idle = w.cycle(&bg()).unwrap();
    assert!(idle.checks.is_empty() && !idle.whole_pass);
    assert_eq!(changes_read(&ct), reads);
}

#[test]
fn the_check_column_of_the_key_names_a_deleted_check() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    w.cycle(&bg()).unwrap();
    ct.change(
        "TmpInvoice",
        11,
        CtOp::Delete,
        key("CheckNo", RawValue::I32(5)),
        None,
    );
    ct.at(11);
    let c = w.cycle(&bg()).unwrap();
    assert_eq!(c.checks, vec![("5".to_owned(), RawValue::I32(5))]);
    assert!(!c.whole_pass);
}

#[test]
fn a_change_naming_no_check_or_too_many_changes_wake_the_whole_open_job() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    w.cycle(&bg()).unwrap();
    // A deleted line: its key has no CheckNo and its row is gone.
    ct.change(
        "TmpTrn",
        11,
        CtOp::Delete,
        key("TrnSeq", RawValue::I32(703)),
        None,
    );
    ct.at(11);
    let (checks, whole) = both(&w);
    assert!(whole);
    assert!(checks.is_empty());

    for n in 0..=i32::try_from(WAKE_MAX_CHANGES).unwrap() {
        ct.change(
            "TmpTrn",
            12,
            CtOp::Insert,
            key("TrnSeq", RawValue::I32(n)),
            Some(line(n, n)),
        );
    }
    ct.at(12);
    let (checks, whole) = both(&w);
    assert!(whole, "a burst is the regular pass's");
    assert!(checks.is_empty());
}

#[test]
fn a_table_without_primary_key_or_tracking_stays_polled_and_is_never_read() {
    let ct = Arc::new(FakeCt::default());
    ct.track("TmpTrn", &[], 0).at(10);
    let w = wake(&ct, Duration::from_secs(3600));
    let first = w.cycle(&bg()).unwrap();
    assert!(first.watched.is_empty());
    assert_eq!(
        first.polled,
        vec![
            ("TmpInvoice".to_owned(), NOT_TRACKED),
            ("TmpTrn".to_owned(), NO_PRIMARY_KEY)
        ]
    );
    ct.change(
        "TmpTrn",
        11,
        CtOp::Insert,
        key("TrnSeq", RawValue::I32(1)),
        Some(line(1, 1)),
    );
    ct.at(11);
    let calls = ct.calls().len();
    let c = w.cycle(&bg()).unwrap();
    assert!(c.checks.is_empty() && !c.whole_pass && c.polled.is_empty());
    assert_eq!(
        ct.calls().len(),
        calls + 1,
        "only the current version until the retry"
    );
    assert!(w.watched().is_empty());

    // After the retry wait a table that gained tracking is watched.
    let ct = Arc::new(FakeCt::default());
    ct.at(10);
    let w = wake(&ct, Duration::ZERO);
    w.cycle(&bg()).unwrap();
    ct.track("TmpInvoice", &["CheckNo"], 0);
    assert_eq!(w.cycle(&bg()).unwrap().watched, vec!["TmpInvoice"]);
}

#[test]
fn with_change_tracking_off_on_the_database_nothing_is_woken() {
    let ct = Arc::new(FakeCt::default());
    ct.track("TmpInvoice", &["CheckNo"], 0);
    let w = wake(&ct, Duration::from_secs(60));
    let c = w.cycle(&bg()).unwrap();
    assert_eq!(c.current_version, None);
    assert!(c.checks.is_empty() && !c.whole_pass);
    assert_eq!(c.polled.len(), 2);
    assert!(c.polled.iter().all(|(_, r)| *r == DATABASE_OFF));
    assert_eq!(ct.calls(), vec!["current"]);
}

#[test]
fn a_failed_read_wakes_the_whole_job_and_polls_only_that_table() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    w.cycle(&bg()).unwrap();
    *lock(&ct.fail_changes) = Some("TmpInvoice".to_owned());
    ct.change(
        "TmpTrn",
        11,
        CtOp::Insert,
        key("TrnSeq", RawValue::I32(9)),
        Some(line(9, 3)),
    );
    ct.at(11);
    let c = w.cycle(&bg()).unwrap();
    assert!(c.whole_pass);
    assert_eq!(c.polled, vec![("TmpInvoice".to_owned(), READ_FAILED)]);
    assert_eq!(c.failed.len(), 1);
    assert_eq!(w.watched(), vec!["TmpTrn"]);
    let next = w.cycle(&bg()).unwrap();
    assert_eq!(
        next.checks,
        vec![("3".to_owned(), RawValue::I32(3))],
        "the other table goes on"
    );
    assert!(!next.whole_pass);
}

#[test]
fn a_database_that_cannot_be_reached_fails_the_cycle() {
    let ct = tracked();
    *lock(&ct.fail_current) = true;
    assert!(wake(&ct, Duration::from_secs(60)).cycle(&bg()).is_err());
}

#[derive(Default)]
struct Recorder {
    checks: Mutex<Vec<String>>,
    all: Mutex<u32>,
}

impl OpenWakeTarget for Recorder {
    fn wake_checks(&self, checks: Vec<(String, RawValue)>, _seen: Option<i64>) {
        lock(&self.checks).extend(checks.into_iter().map(|(k, _)| k));
    }
    fn wake_all(&self) {
        *lock(&self.all) += 1;
    }
}

#[test]
fn the_run_loop_wakes_its_target_until_cancelled() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    let target = Recorder::default();
    let ctx = bg().child();
    let mut cycles = 0;
    ct.change(
        "TmpTrn",
        11,
        CtOp::Insert,
        key("TrnSeq", RawValue::I32(9)),
        Some(line(9, 3)),
    );
    w.run(&target, &ctx, &mut |_| {
        cycles += 1;
        if cycles == 1 {
            ct.at(11);
        } else if cycles == 3 {
            // One table per cycle: TmpInvoice, then TmpTrn.
            ctx.cancel();
        }
    });
    assert_eq!(*lock(&target.checks), vec!["3"]);
    assert_eq!(*lock(&target.all), 0);
}

/// Open checks 1..=20, five lines each (as `OpenCheckTwoPhaseTests`).
fn open_site() -> Harness {
    let h = Harness::new();
    h.source
        .table("TmpInvoice")
        .table("TmpTrn")
        .table("Invoice")
        .table("InvoiceCxl")
        .table("VoidTrn");
    for c in 1..=20 {
        h.source.add(
            "TmpInvoice",
            vec![row(&[
                ("CheckNo", RawValue::I32(c)),
                ("OpenTime", local(0, 10)),
                ("SubTotal", dec("50000")),
            ])],
        );
        for l in 1..=5 {
            h.source.add("TmpTrn", vec![line(c * 100 + l, c)]);
        }
    }
    h
}

#[test]
fn a_woken_pass_reads_only_that_check_without_signatures_and_the_poll_agrees() {
    let h = open_site();
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();
    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(703),
        "ItemPrice",
        dec("9999"),
    );
    let signatures = h.source.signature_query_count();

    let pass = PassStamp::begin_seen(Some(42));
    let report = e.run_open_wake(&[RawValue::I32(7)], &bg()).unwrap();
    drop(pass);

    assert_eq!(
        h.source.signature_query_count(),
        signatures,
        "phase 1 skipped"
    );
    assert!(
        report.open_rows_read <= 2 * (1 + 5),
        "{}",
        report.open_rows_read
    );
    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
    assert!(h.sink.rows("TmpInvoice").is_empty());
    assert!(h.sink.batches().iter().all(|b| b.hops.t_seen == Some(42)));

    // The regular pass stays the source of truth and finds nothing left to send.
    e.run_open_checks(&bg()).unwrap();
    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
    assert!(h.sink.tombstones("TmpTrn").is_empty());
}

#[test]
fn a_woken_check_that_is_gone_is_left_to_the_poll() {
    let h = open_site();
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();
    h.source.remove("TmpTrn", |r| int(r, "CheckNo") == Some(7));
    h.source
        .remove("TmpInvoice", |r| int(r, "CheckNo") == Some(7));
    let report = e.run_open_wake(&[RawValue::I32(7)], &bg()).unwrap();
    assert_eq!(report.batches, 0);
    assert!(
        h.sink.batches().is_empty(),
        "no vanish counting in a woken pass"
    );
}

#[test]
fn with_the_flag_off_options_and_runtime_config_are_unchanged() {
    let runtime = RuntimeConfig::default();
    assert!(!runtime.open_ct_wake);
    assert!(!runtime.to_json().contains("openCtWake"));
    let o = options_for(
        &runtime,
        Arc::new(TimeZone::utc()),
        "agent-test",
        &CaptureTimings::default(),
    );
    assert!(!o.open_ct_wake);
    let on = RuntimeConfig {
        open_ct_wake: true,
        ..RuntimeConfig::default()
    };
    assert!(
        options_for(
            &on,
            Arc::new(TimeZone::utc()),
            "a",
            &CaptureTimings::default()
        )
        .open_ct_wake
    );
}

type Done = mpsc::Receiver<(String, i32, Vec<Option<i64>>)>;

/// A scheduler over `h` whose open job polls every `open`; completions go to the receiver
/// with the job name, its batches and the `t_seen` of the batches sent meanwhile.
fn scheduler(h: &Harness, open: Duration) -> (Arc<CaptureScheduler>, Done) {
    let mut o = h.options.clone();
    o.open_interval = open;
    o.open_max_duty_cycle = 0.9;
    let engine = Arc::new(
        super::engine::CaptureEngine::new(
            o.clone(),
            catalog(),
            h.source.clone(),
            h.state.clone(),
            h.sink.clone(),
            Some(h.sink.clone()),
            Some(h.echo.clone()),
            Some(h.clock.clone()),
        )
        .unwrap(),
    );
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink = h.sink.clone();
    let completed: super::scheduler::Completed = Box::new(move |job, report, _, _| {
        let seen = sink.batches().iter().map(|b| b.hops.t_seen).collect();
        sink.clear();
        let _ = lock(&tx).send((job.to_owned(), report.map_or(0, |r| r.batches), seen));
    });
    (
        Arc::new(CaptureScheduler::new(engine, o, Some(completed))),
        rx,
    )
}

fn next_of(rx: &Done, job: &str) -> (i32, Vec<Option<i64>>) {
    loop {
        let (name, batches, seen) = rx.recv_timeout(Duration::from_secs(10)).expect(job);
        if name == job {
            return (batches, seen);
        }
    }
}

#[test]
fn a_wake_runs_a_pass_over_the_check_long_before_the_next_poll() {
    let h = open_site();
    let (s, rx) = scheduler(&h, Duration::from_secs(3600));
    let ctx = bg().child();
    let run = {
        let (s, ctx) = (s.clone(), ctx.clone());
        std::thread::spawn(move || s.run(&ctx))
    };
    let (first, _) = next_of(&rx, OPEN_JOB);
    assert!(first > 0, "the first poll sends the open checks");
    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(203),
        "ItemPrice",
        dec("7"),
    );
    s.wake_open_checks(vec![("2".to_owned(), RawValue::I32(2))], Some(99));
    let (batches, seen) = next_of(&rx, OPEN_WAKE_JOB);
    assert_eq!(batches, 1);
    assert_eq!(seen, vec![Some(99)], "t_seen is when the version moved");
    ctx.cancel();
    assert!(run.join().unwrap().is_err_and(|e| e.is_cancelled()));
}

#[test]
fn an_open_poll_stamps_the_end_of_the_previous_pass_as_t_seen() {
    let h = open_site();
    let (s, rx) = scheduler(&h, Duration::from_millis(20));
    let ctx = bg().child();
    let run = {
        let (s, ctx) = (s.clone(), ctx.clone());
        std::thread::spawn(move || s.run(&ctx))
    };
    let (_, first) = next_of(&rx, OPEN_JOB);
    assert!(first.iter().all(Option::is_none), "no previous pass");
    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(203),
        "ItemPrice",
        dec("7"),
    );
    let seen = loop {
        let (batches, seen) = next_of(&rx, OPEN_JOB);
        if batches > 0 {
            break seen;
        }
    };
    assert!(seen.iter().all(Option::is_some), "{seen:?}");
    ctx.cancel();
    run.join().unwrap().unwrap_err();
}

#[test]
fn a_moved_version_reads_one_watched_table_per_poll_round_robin() {
    let ct = tracked();
    let w = wake(&ct, Duration::from_secs(60));
    w.cycle(&bg()).unwrap();
    ct.change(
        "TmpInvoice",
        11,
        CtOp::Update,
        key("CheckNo", RawValue::I32(1)),
        None,
    );
    ct.change(
        "TmpTrn",
        11,
        CtOp::Insert,
        key("TrnSeq", RawValue::I32(201)),
        Some(line(201, 2)),
    );
    ct.at(11);
    let first = w.cycle(&bg()).unwrap();
    assert_eq!(first.checks, vec![("1".to_owned(), RawValue::I32(1))]);
    let second = w.cycle(&bg()).unwrap();
    assert_eq!(second.checks, vec![("2".to_owned(), RawValue::I32(2))]);
    // Both caught up: nothing read until the version moves again.
    w.cycle(&bg()).unwrap();
    ct.change(
        "TmpInvoice",
        12,
        CtOp::Update,
        key("CheckNo", RawValue::I32(3)),
        None,
    );
    ct.at(12);
    let third = w.cycle(&bg()).unwrap();
    assert_eq!(
        third.checks,
        vec![("3".to_owned(), RawValue::I32(3))],
        "wrapped to the first"
    );
    let order: Vec<(String, i64, i64)> = ct
        .queries()
        .into_iter()
        .map(|q| (q.table, q.after, q.upto))
        .collect();
    assert_eq!(
        order,
        vec![
            ("TmpInvoice".to_owned(), 10, 11),
            ("TmpTrn".to_owned(), 10, 11),
            ("TmpInvoice".to_owned(), 11, 12),
        ],
        "one CHANGETABLE statement per poll"
    );
    // TmpTrn is still behind at 11 and is read up to 12 in the next cycle.
    assert!(w.cycle(&bg()).unwrap().checks.is_empty());
    let last = ct.queries().pop().unwrap();
    assert_eq!(
        (last.table.as_str(), last.after, last.upto),
        ("TmpTrn", 11, 12)
    );
}

#[test]
fn with_no_table_watched_the_loop_waits_the_retry_instead_of_polling() {
    let ct = Arc::new(FakeCt::default());
    ct.at(10);
    let w = wake(&ct, Duration::from_secs(3600));
    let target = Recorder::default();
    let ctx = bg().child();
    std::thread::scope(|s| {
        let run_ctx = ctx.clone();
        let (w, target) = (&w, &target);
        let h = s.spawn(move || w.run(target, &run_ctx, &mut |_| {}));
        std::thread::sleep(Duration::from_millis(200));
        ctx.cancel();
        h.join().unwrap();
    });
    let polls = ct.calls().iter().filter(|c| *c == "current").count();
    assert_eq!(polls, 1, "not every 20 ms: {:?}", ct.calls());
}

#[test]
fn a_failed_wake_pass_backs_off_from_the_open_interval() {
    use super::governor::{PollBudget, PollGovernor};
    use super::scheduler::wake_delay;
    let mut g = PollGovernor::new(PollBudget {
        max_duty_cycle: 0.5,
        max_backoff: Duration::from_secs(10),
        ..PollBudget::default()
    });
    let open = Duration::from_millis(100);
    let ms = Duration::from_millis;
    assert_eq!(
        wake_delay(&mut g, open, ms(10), false),
        ms(10),
        "duty cycle only"
    );
    let first = wake_delay(&mut g, open, ms(1), true);
    let second = wake_delay(&mut g, open, ms(1), true);
    assert!(first >= open, "{first:?}");
    assert!(second > first, "doubles per failure: {first:?} {second:?}");
    assert_eq!(
        wake_delay(&mut g, open, ms(10), false),
        ms(10),
        "reset after a good pass"
    );
}
