//! RT-1318 L1: Change Tracking on the open-check tables wakes the open-check pass for the
//! check it names; the flag off changes nothing, a table without a primary key is skipped.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::ct_reader::CtOp;
use super::ct_test_support::*;
use super::open_ct_wake::{OpenCtWake, OpenWake, WakeSink, WokenCheck};
use super::scheduler::{CaptureScheduler, OPEN_JOB, OPEN_WAKE_JOB};
use super::source::VendorRow;
use super::test_support::*;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

fn tmp_invoice(check: i32) -> VendorRow {
    row(&[
        ("CheckNo", RawValue::I32(check)),
        ("OpenTime", local(0, 10)),
        ("SubTotal", dec("50000")),
    ])
}

fn tmp_trn(seq: i32, check: i32, price: &str) -> VendorRow {
    row(&[
        ("TrnSeq", RawValue::I32(seq)),
        ("CheckNo", RawValue::I32(check)),
        ("ItemPrice", dec(price)),
    ])
}

/// The CT site plus two open checks (7, 8); its database tracks `TmpTrn` (key `TrnSeq`)
/// but not `TmpInvoice` (no primary key).
fn open_site() -> Site {
    let site = Site::new();
    site.h
        .source
        .table("TmpInvoice")
        .table("TmpTrn")
        .table("InvoiceCxl")
        .table("VoidTrn");
    for c in [7, 8] {
        site.h.source.add("TmpInvoice", vec![tmp_invoice(c)]);
        site.h
            .source
            .add("TmpTrn", vec![tmp_trn(c * 100 + 1, c, "1000")]);
    }
    site.ct.track("TmpTrn", &["TrnSeq"], 0);
    site
}

fn recorder() -> (WakeSink, Arc<Mutex<Vec<OpenWake>>>) {
    let seen: Arc<Mutex<Vec<OpenWake>>> = Arc::default();
    let s = seen.clone();
    (Arc::new(move |w| lock(&s).push(w)), seen)
}

/// Check 7's line changes at `version`, in the source and in Change Tracking.
fn change_line_of_7(site: &Site, version: i64) {
    site.h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(701),
        "ItemPrice",
        dec("9999"),
    );
    site.ct.change(
        "TmpTrn",
        version,
        CtOp::Update,
        key("TrnSeq", RawValue::I32(701)),
        Some(tmp_trn(701, 7, "9999")),
    );
    site.ct.at(version);
}

#[test]
fn with_the_flag_off_the_open_check_tables_are_never_asked_and_nothing_is_woken() {
    let site = open_site();
    let e = site.modes_engine(&ct_on(&[]));
    let reader = site.reader(true, &["Invoice"]);
    site.ct.at(1);
    e.run_change_tracking(&reader, &bg()).unwrap();
    change_line_of_7(&site, 2);
    let cycle = e.run_change_tracking(&reader, &bg()).unwrap();

    assert_eq!(cycle.woken, 0);
    assert!(
        site.ct.calls().iter().all(|c| !c.contains("Tmp")),
        "no statement about an open-check table: {:?}",
        site.ct.calls()
    );
    let report = e.run_open_wake(&bg()).unwrap();
    assert_eq!((report.open_rows_read, report.batches), (0, 0));
}

#[test]
fn a_change_on_a_tmp_table_wakes_its_check_in_the_same_ct_poll_and_only_it_is_read() {
    let site = open_site();
    let e = site.modes_engine(&ct_on(&[]));
    let (sink, seen) = recorder();
    let reader = site
        .reader(true, &["Invoice"])
        .with_open_wake(OpenCtWake::new(sink));
    e.run_open_checks(&bg()).unwrap();
    site.h.sink.clear();
    site.ct.at(1);
    let start = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(
        start.woken, 0,
        "the first version seen is the start, not a wake"
    );

    change_line_of_7(&site, 2);
    let cycle = e.run_change_tracking(&reader, &bg()).unwrap();

    // One CT poll: the cycle that saw version 2 woke check 7.
    assert_eq!(cycle.woken, 1);
    let wakes = lock(&seen).clone();
    assert_eq!(wakes.len(), 1);
    assert!(!wakes[0].all);
    let keys: Vec<&str> = wakes[0].checks.iter().map(|w| w.key.as_str()).collect();
    assert_eq!(keys, ["7"]);
    assert!(
        site.h.sink.rows("TmpTrn").is_empty(),
        "the reader itself sends nothing"
    );

    e.wake_open_checks(wakes[0].checks.clone());
    let report = e.run_open_wake(&bg()).unwrap();
    assert_eq!(site.h.sink.rows("TmpTrn").len(), 1);
    assert!(site.h.sink.rows("TmpInvoice").is_empty());
    assert!(
        report.open_phases.keys().all(|p| !p.starts_with("sig:")),
        "no phase-1 signatures: {:?}",
        report.open_phases.keys()
    );
    assert_eq!(report.open_checks_emitted, 1);
    assert_eq!(report.open_wake_emits.len(), 1);
    assert!(
        report.open_rows_read <= 2 * 2,
        "only check 7 is read (and re-read once to stabilise): {}",
        report.open_rows_read
    );

    // Polling stays authoritative and agrees: the next pass sends nothing again.
    let polled = e.run_open_checks(&bg()).unwrap();
    assert_eq!(polled.open_checks_emitted, 0);
    assert_eq!(site.h.sink.rows("TmpTrn").len(), 1);
}

#[test]
fn a_tmp_table_without_a_primary_key_is_skipped_and_stays_polled() {
    let site = open_site();
    let e = site.modes_engine(&ct_on(&[]));
    let (sink, seen) = recorder();
    let reader = site
        .reader(true, &["Invoice"])
        .with_open_wake(OpenCtWake::new(sink));
    site.ct.at(1);
    e.run_change_tracking(&reader, &bg()).unwrap();
    site.ct.at(2);
    let cycle = e.run_change_tracking(&reader, &bg()).unwrap();

    assert!(cycle.wake_skipped.iter().any(|t| t == "TmpInvoice"));
    assert!(!site.ct.calls().iter().any(|c| c == "changes:TmpInvoice"));
    assert!(site.ct.calls().iter().any(|c| c == "changes:TmpTrn"));
    assert!(lock(&seen).is_empty(), "nothing changed: no wake");

    site.ct.at(3);
    let again = e.run_change_tracking(&reader, &bg()).unwrap();
    assert!(again.wake_skipped.is_empty(), "skipped once per session");
    let asked = site
        .ct
        .calls()
        .iter()
        .filter(|c| *c == "primary_key:TmpInvoice")
        .count();
    assert_eq!(asked, 1);
}

#[test]
fn a_wake_runs_the_open_wake_pass_at_once_without_moving_the_open_job() {
    let site = open_site();
    let mut o = opts();
    let hour = Duration::from_secs(3600);
    o.open_interval = hour;
    o.ledger_tail_interval = hour;
    o.ledger_rescan_interval = hour;
    o.master_interval = hour;
    let e = Arc::new(site.h.engine());
    let (tx, rx) = mpsc::channel::<String>();
    let tx = Mutex::new(tx);
    let s = Arc::new(CaptureScheduler::new(
        e,
        o,
        Some(Box::new(move |job, _, _, _| {
            let _ = lock(&tx).send(job.to_owned());
        })),
    ));
    let jobs = s.job_names().len();
    let ctx = Ctx::background().child();
    let (runner, run_ctx) = (s.clone(), ctx.clone());
    let handle = std::thread::spawn(move || runner.run(&run_ctx));
    for _ in 0..jobs {
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    site.h.sink.clear();
    change_line_of_7(&site, 2);

    let woke = Instant::now();
    s.wake_open_checks(OpenWake {
        checks: vec![WokenCheck {
            key: "7".to_owned(),
            value: RawValue::I32(7),
            at: woke,
        }],
        all: false,
    });
    let job = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    ctx.cancel();
    let _ = handle.join();

    assert_eq!(job, OPEN_WAKE_JOB);
    assert_ne!(job, OPEN_JOB);
    assert_eq!(site.h.sink.rows("TmpTrn").len(), 1);
}
