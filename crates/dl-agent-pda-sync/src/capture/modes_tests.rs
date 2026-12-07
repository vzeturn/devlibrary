//! RT-1318 S10: the capture mode of each table, the polling jobs around the Change Tracking
//! reader, and the flag off leaving capture exactly as it was.

use std::sync::Arc;
use std::time::Duration;

use super::ct_reader::CtOp;
use super::ct_test_support::*;
use super::engine::CaptureEngine;
use super::modes::{CaptureMode, CaptureModeSettings, CaptureModes};
use super::plan::CaptureStrategy;
use super::scheduler::{CT_RESCAN_JOB, CaptureScheduler, OPEN_JOB};
use super::test_support::*;
use crate::config::time::Clock;
use crate::contracts::mapping::RawValue;

fn group(code: &str) -> super::source::VendorRow {
    row(&[("CGGroupCode", RawValue::from(code))])
}

/// A site with a ledger (`Invoice`) and two masters (`CGGroup`, `DefRVCList`) to poll.
fn polled_site() -> Site {
    let site = Site::new();
    site.h.source.table("ReOpenLog");
    site.h
        .source
        .add("Invoice", vec![invoice(1, "100"), invoice(2, "50")]);
    site.h.source.add("CGGroup", vec![group("G1")]);
    site.h.source.add(
        "DefRVCList",
        vec![row(&[
            ("RVCNo", RawValue::I32(1)),
            ("RVCName", RawValue::from("Cafe")),
            ("Picture", RawValue::Null),
        ])],
    );
    site
}

/// Every job of the scheduler once, then a change and the polling jobs again.
fn poll_everything(site: &Site, e: &CaptureEngine) -> Vec<i32> {
    let mut batches = vec![e.run_initial_snapshot(&bg()).unwrap().report.batches];
    for run in [
        CaptureEngine::run_open_checks,
        CaptureEngine::run_ledger_tail,
        CaptureEngine::run_ledger_rescan,
        CaptureEngine::run_masters,
        CaptureEngine::run_ledger_load_resume,
        CaptureEngine::run_key_repairs,
        CaptureEngine::run_ct_rescan,
    ] {
        batches.push(run(e, &bg()).unwrap().batches);
    }
    site.h.source.add("Invoice", vec![invoice(3, "75")]);
    site.h.source.add("CGGroup", vec![group("G2")]);
    batches.push(e.run_ledger_tail(&bg()).unwrap().batches);
    batches.push(e.run_masters(&bg()).unwrap().batches);
    batches
}

#[test]
fn with_the_flag_off_capture_is_exactly_as_before() {
    let off = CaptureModeSettings {
        change_tracking: false,
        tables: vec!["Invoice".to_owned(), "CGGroup".to_owned()],
        retry_after: Duration::from_secs(1),
        open_ct_wake: false,
    };
    let (before, after) = (polled_site(), polled_site());
    let plain = before.h.engine();
    let flagged = after.h.engine().with_change_tracking(&off);
    assert!(CaptureModes::resolve(&off, plain.plan()).is_none());
    assert!(flagged.capture_modes().is_none());

    let jobs = |e: CaptureEngine| CaptureScheduler::new(Arc::new(e), opts(), None).job_names();
    let s9 = [
        OPEN_JOB,
        "ledger-tail",
        "ledger-rescan",
        "masters",
        "ledger-load",
        "key-repair",
    ];
    assert_eq!(jobs(before.h.engine()), s9);
    assert_eq!(jobs(after.h.engine().with_change_tracking(&off)), s9);

    assert_eq!(
        poll_everything(&before, &plain),
        poll_everything(&after, &flagged)
    );
    assert_eq!(before.h.source.queries(), after.h.source.queries());
    for table in ["Invoice", "CGGroup", "DefRVCList"] {
        assert_eq!(
            before.h.sink.rows(table),
            after.h.sink.rows(table),
            "{table}"
        );
        assert_eq!(
            before.h.sink.tombstones(table),
            after.h.sink.tombstones(table),
            "{table}"
        );
    }
    assert!(!before.h.sink.rows("CGGroup").is_empty());
    assert!(before.ct.calls().is_empty() && after.ct.calls().is_empty());
}

#[test]
fn candidates_are_the_allowed_tables_that_are_no_open_checks() {
    let site = Site::new();
    let plan = site.h.engine().plan().clone();
    let every = CaptureModes::resolve(&ct_on(&[]), &plan).expect("candidates");
    let names = every.tables();
    assert!(names.iter().any(|t| t == "Invoice") && names.iter().any(|t| t == "CGGroup"));
    assert!(!plan.open.is_empty());
    for p in plan.all() {
        let candidate = names.iter().any(|t| t == p.name());
        let eligible =
            p.strategy != CaptureStrategy::OpenSnapshotDiff && !p.table.duplicate_rows_tolerated;
        assert_eq!(candidate, eligible, "{}", p.name());
    }
    assert!(
        every.modes().iter().all(|(_, m)| *m == CaptureMode::Poll),
        "polled until the reader confirms them"
    );

    let listed = CaptureModes::resolve(&ct_on(&["invoice"]), &plan).unwrap();
    assert_eq!(listed.tables(), ["Invoice"]);
    let open = plan.open[0].name();
    assert!(
        CaptureModes::resolve(&ct_on(&[open]), &plan).is_none(),
        "{open} is an open-check table"
    );
    assert_eq!(listed.mode(open), CaptureMode::Poll);
}

#[test]
fn a_tracked_table_is_read_by_change_tracking() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    site.store("Invoice", 1);
    site.store("CGGroup", 2);
    site.ct.at(2);
    site.invoice_at(2, 1);
    let out = e
        .run_change_tracking(&site.reader(true, &["Invoice", "CGGroup"]), &bg())
        .unwrap();
    assert_eq!(
        out.mode_changes,
        [
            ("Invoice".to_owned(), CaptureMode::ChangeTracking),
            ("CGGroup".to_owned(), CaptureMode::ChangeTracking)
        ]
    );
    assert_eq!(modes.mode("Invoice"), CaptureMode::ChangeTracking);
    assert_eq!(sent_checks(&site.h), ["1"]);
}

#[test]
fn an_untracked_table_or_database_stays_polled_until_the_retry() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    // The database does not track at all.
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert!(out.current_version.is_none());
    assert!(out.mode_changes.is_empty(), "never left polling");
    assert!(!modes.readable("Invoice", site.h.clock.now()));

    // The database tracks, `Invoice` does not.
    site.h.clock.advance(modes_retry());
    *lock(&site.ct.min_valid) = vec![("CGGroup".to_owned(), 0)];
    site.store("Invoice", 1);
    site.store("CGGroup", 2);
    site.ct.at(2);
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(out.not_tracked, ["Invoice"]);
    assert_eq!(modes.mode("Invoice"), CaptureMode::Poll);
    assert_eq!(modes.mode("CGGroup"), CaptureMode::ChangeTracking);
    assert!(!modes.readable("Invoice", site.h.clock.now()));
}

fn modes_retry() -> Duration {
    CaptureModeSettings::default().retry_after + Duration::from_secs(1)
}

#[test]
fn a_primary_key_that_is_not_the_catalog_key_keeps_the_table_polled_for_good() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&["Invoice"]));
    let modes = e.capture_modes().unwrap().clone();
    *lock(&site.ct.keys) = vec![(
        "Invoice".to_owned(),
        vec!["CheckNo".to_owned(), "Extra".to_owned()],
    )];
    site.store("Invoice", 1);
    site.ct.at(2);
    let reader = site.reader(true, &["Invoice"]);
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(out.ineligible, ["Invoice"]);
    assert_eq!(modes.mode("Invoice"), CaptureMode::Poll);
    site.h.clock.advance(modes_retry());
    site.ct.at(3);
    e.run_change_tracking(&reader, &bg()).unwrap();
    assert!(!modes.readable("Invoice", site.h.clock.now()));
    assert_eq!(
        site.ct
            .calls()
            .iter()
            .filter(|c| c.ends_with(":Invoice"))
            .count(),
        1,
        "asked once: {:?}",
        site.ct.calls()
    );
    assert!(
        modes.gate_for(e.plan().ledger.as_slice()).is_none(),
        "polling never waits for the reader on a rejected table"
    );
}

#[test]
fn the_reader_never_reads_an_open_check_table() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&[]));
    let open = e.plan().open[0].name().to_owned();
    site.ct.track(&open, &["CheckNo"], 0);
    site.ct.at(2);
    e.run_change_tracking(&site.reader(true, &[&open]), &bg())
        .unwrap();
    assert!(
        !site
            .ct
            .calls()
            .iter()
            .any(|c| c.ends_with(&format!(":{open}"))),
        "{:?}",
        site.ct.calls()
    );
}

#[test]
fn polling_skips_the_tables_change_tracking_reads_and_the_rescan_still_covers_them() {
    let site = polled_site();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    assert!(e.plan().masters.iter().any(|p| p.name() == "CGGroup"));
    e.run_initial_snapshot(&bg()).unwrap();
    site.h.sink.clear();
    // Both are at the database's version: confirmed without a read.
    site.store("Invoice", 5);
    site.store("CGGroup", 5);
    site.ct.at(5);
    e.run_change_tracking(&site.reader(true, &["Invoice", "CGGroup"]), &bg())
        .unwrap();
    assert_eq!(modes.mode("CGGroup"), CaptureMode::ChangeTracking);
    assert_eq!(modes.mode("Invoice"), CaptureMode::ChangeTracking);

    site.h.source.add("Invoice", vec![invoice(3, "75")]);
    site.h.source.add("CGGroup", vec![group("G2")]);
    site.h.source.update(
        "DefRVCList",
        |r| int(r, "RVCNo") == Some(1),
        "RVCName",
        RawValue::from("Bar"),
    );
    e.run_masters(&bg()).unwrap();
    e.run_ledger_tail(&bg()).unwrap();
    assert_eq!(site.h.sink.rows("DefRVCList").len(), 1, "still polled");
    assert!(site.h.sink.rows("CGGroup").is_empty());
    assert!(site.h.sink.rows("Invoice").is_empty());

    let jobs =
        CaptureScheduler::new(Arc::new(site.modes_engine(&ct_on(&[]))), opts(), None).job_names();
    assert_eq!(jobs.last(), Some(&CT_RESCAN_JOB));
    e.run_ct_rescan(&bg()).unwrap();
    assert_eq!(site.h.sink.rows("CGGroup").len(), 1, "the safety net scan");
    e.run_ledger_rescan(&bg()).unwrap();
    assert_eq!(sent_checks(&site.h), ["3"], "the ledger rescan");
}

/// RT-1318: a baseline skips the versions up to it, so what changed between the table's
/// last poll and the baseline is sent by one more polling pass before polling lets go.
#[test]
fn a_baselined_table_is_polled_once_more_before_change_tracking_takes_over() {
    let site = polled_site();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    e.run_initial_snapshot(&bg()).unwrap();
    site.h.sink.clear();
    // Changed after the last poll and before the baseline: no version after it names them.
    site.h.source.add("Invoice", vec![invoice(3, "75")]);
    site.h.source.add("CGGroup", vec![group("G2")]);
    site.ct.at(5);
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(out.baselined, ["Invoice", "CGGroup"]);
    assert!(out.fallbacks.is_empty() && out.mode_changes.is_empty());
    assert!(lock(&site.fallback.asked).is_empty());
    assert!(site.h.sink.rows("Invoice").is_empty() && site.h.sink.rows("CGGroup").is_empty());
    assert_eq!(modes.mode("Invoice"), CaptureMode::Poll);
    assert_eq!(modes.mode("CGGroup"), CaptureMode::Poll);

    // A later cycle reads them and still leaves them polled.
    site.ct.at(6);
    e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(modes.mode("Invoice"), CaptureMode::Poll);

    let tail = e.run_ledger_tail(&bg()).unwrap();
    assert_eq!(sent_checks(&site.h), ["3"], "the gap before the baseline");
    assert_eq!(modes.mode("Invoice"), CaptureMode::ChangeTracking);
    assert_eq!(modes.mode("CGGroup"), CaptureMode::Poll, "its own pass");
    assert!(
        tail.notes.iter().any(|n| n.starts_with("Invoice:")),
        "{:?}",
        tail.notes
    );
    e.run_masters(&bg()).unwrap();
    assert_eq!(site.h.sink.rows("CGGroup").len(), 1);
    assert_eq!(modes.mode("CGGroup"), CaptureMode::ChangeTracking);

    // Polling let go: a change no version names is left to the rescans.
    site.h.source.add("Invoice", vec![invoice(4, "20")]);
    e.run_ledger_tail(&bg()).unwrap();
    assert_eq!(sent_checks(&site.h), ["3"]);
}

#[test]
fn a_failed_read_puts_that_table_back_on_polling_until_its_retry() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    site.store("Invoice", 1);
    site.store("CGGroup", 1);
    site.ct.at(2);
    site.invoice_at(2, 1);
    e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(modes.mode("Invoice"), CaptureMode::ChangeTracking);

    *lock(&site.ct.fail_changes) = Some("Invoice".to_owned());
    site.ct.at(3);
    site.invoice_at(3, 2);
    site.ct.change(
        "CGGroup",
        3,
        CtOp::Insert,
        key("CGGroupCode", RawValue::from("G1")),
        Some(group("G1")),
    );
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(out.failed[0].0, "Invoice");
    assert_eq!(
        out.mode_changes,
        [("Invoice".to_owned(), CaptureMode::Poll)]
    );
    assert_eq!(modes.mode("Invoice"), CaptureMode::Poll);
    assert_eq!(
        modes.mode("CGGroup"),
        CaptureMode::ChangeTracking,
        "only that table"
    );
    assert_eq!(site.h.sink.rows("CGGroup").len(), 1);
    assert_eq!(site.stored("Invoice").as_deref(), Some("2"));
    assert_eq!(modes.polled(&e.plan().ledger).len(), e.plan().ledger.len());

    // Not retried before its time.
    *lock(&site.ct.fail_changes) = None;
    let before = site.ct.calls().len();
    e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(site.ct.calls()[before..], ["current".to_owned()]);

    site.h.clock.advance(modes_retry());
    let out = e.run_change_tracking(&reader, &bg()).unwrap();
    assert_eq!(
        out.mode_changes,
        [("Invoice".to_owned(), CaptureMode::ChangeTracking)]
    );
    assert_eq!(sent_checks(&site.h), ["1", "2"]);
    assert_eq!(site.stored("Invoice").as_deref(), Some("3"));
}

#[test]
fn a_failed_cycle_puts_every_table_back_on_polling() {
    let site = Site::new();
    let e = site.modes_engine(&ct_on(&["Invoice", "CGGroup"]));
    let modes = e.capture_modes().unwrap().clone();
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    site.store("Invoice", 1);
    site.store("CGGroup", 1);
    site.ct.at(1);
    e.run_change_tracking(&reader, &bg()).unwrap();
    assert!(
        modes
            .modes()
            .iter()
            .all(|(_, m)| *m == CaptureMode::ChangeTracking)
    );
    *lock(&site.ct.fail_current) = true;
    assert!(e.run_change_tracking(&reader, &bg()).is_err());
    assert!(modes.modes().iter().all(|(_, m)| *m == CaptureMode::Poll));
    modes.stop();
    assert!(!modes.retry_due(site.h.clock.now()));
    assert!(!modes.readable("Invoice", site.h.clock.now()));
}
