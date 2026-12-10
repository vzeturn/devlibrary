//! A first pass on a big POS: a statement that times out is CAPTURE_SLOW, the snapshot keeps
//! its keyset position and finishes on the next pass, and the source runs the load in
//! snapshot mode (longer statement timeout) and only then.

use super::context::SnapshotProgress;
use super::failure::classify;
use super::source::VendorRow;
use super::test_support::*;
use crate::config::codes;
use crate::contracts::mapping::RawValue;

fn inv(check_no: i32) -> VendorRow {
    row(&[
        ("CheckNo", RawValue::I32(check_no)),
        ("CloseTime", local(0, 10)),
        ("SubTotal", dec("100")),
    ])
}

fn site(n: i32) -> Harness {
    let h = Harness::new();
    h.source.add("Invoice", (1..=n).map(inv).collect());
    h
}

#[test]
fn a_timed_out_statement_is_capture_slow_and_the_pos_stays_reachable() {
    let h = site(3);
    // Query 1 pins the watermark, 2 is the first chunk: fail the second chunk.
    *h.source.timeout_at.lock().unwrap() = Some(3);
    let err = h.engine().run_initial_snapshot(&bg()).unwrap_err();
    assert!(err.is_busy());
    let failure = classify(&err);
    assert_eq!(failure.code, codes::CAPTURE_SLOW);
    assert_eq!(failure.sql_reachable, Some(true));
}

#[test]
fn a_lock_timeout_stays_sql_busy() {
    let busy = super::error::CaptureError::busy(
        "Read abandoned (SQL error 1222).",
        Some(super::error::CaptureError::sql(
            crate::reporting::sql_error::SqlFailure::single(1222, 16, "Lock request time out"),
        )),
    );
    assert_eq!(classify(&busy).code, codes::SQL_BUSY);
}

#[test]
fn the_snapshot_resumes_from_the_last_key_after_a_timeout_and_does_not_resend() {
    let h = site(5);
    let probe = h.engine();
    // Find a query number inside the chunk loop: count queries of a clean run first.
    let clean = site(5);
    clean.engine().run_initial_snapshot(&bg()).unwrap();
    let total = clean.source.query_count();
    assert!(total > 4);
    // Time out the second-to-last statement: part of the load is already persisted.
    *h.source.timeout_at.lock().unwrap() = Some(total - 1);
    let first = probe.run_initial_snapshot(&bg());
    assert!(first.unwrap_err().is_busy());
    let sent_before = h.sink.rows("Invoice").len();
    assert!(sent_before > 0, "chunks before the timeout were sent");

    let second = h.engine().run_initial_snapshot(&bg()).unwrap();
    assert!(second.complete);
    assert_eq!(
        h.sink.rows("Invoice").len(),
        5,
        "every row once, none twice"
    );
    let invoice_reads_after = h
        .source
        .queries()
        .iter()
        .filter(|q| q.table == "Invoice" && q.after.is_some())
        .count();
    assert!(invoice_reads_after > 0, "the retry continued after a key");
}

#[test]
fn the_source_is_in_snapshot_mode_only_while_the_initial_load_runs() {
    let h = site(2);
    let e = h.engine();
    e.run_initial_snapshot(&bg()).unwrap();
    assert_eq!(*h.source.snapshot_modes.lock().unwrap(), [true, false]);
    e.run_ledger_tail(&bg()).unwrap();
    assert_eq!(
        h.source.snapshot_modes.lock().unwrap().len(),
        2,
        "steady-state jobs never touch the mode"
    );
}

#[test]
fn a_timeout_mode_is_released_even_when_the_load_fails() {
    let h = site(3);
    *h.source.timeout_at.lock().unwrap() = Some(3);
    let e = h.engine();
    assert!(e.run_initial_snapshot(&bg()).is_err());
    assert_eq!(*h.source.snapshot_modes.lock().unwrap(), [true, false]);
}

#[test]
fn progress_counts_the_tables_finished_in_the_ledger_phase() {
    let h = site(3);
    let e = h.engine();
    assert_eq!(e.snapshot_progress(), None);
    e.run_initial_snapshot(&bg()).unwrap();
    let p = e.snapshot_progress().expect("progress after a load");
    assert_eq!(p.done, p.total);
    assert_eq!(p.percent(), 100);
    assert_eq!(
        SnapshotProgress {
            phase: "win".into(),
            done: 1,
            total: 4
        }
        .percent(),
        25
    );
}
