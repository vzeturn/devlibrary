//! `OpenCheckTwoPhaseTests` (RT-0759, ADR 0153): unchanged open checks are detected by a
//! per-check signature instead of re-reading every row.

use std::time::Duration;

use super::test_support::*;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

fn site(checks: i32, lines_per_check: i32, full_every: i32) -> Harness {
    let mut h = Harness::new();
    h.options.open_full_read_every = full_every;
    h.source
        .table("TmpInvoice")
        .table("TmpTrn")
        .table("Invoice")
        .table("InvoiceCxl")
        .table("VoidTrn");
    for c in 1..=checks {
        h.source.add(
            "TmpInvoice",
            vec![row(&[
                ("CheckNo", RawValue::I32(c)),
                ("OpenTime", local(0, 10)),
                ("SubTotal", dec("50000")),
            ])],
        );
        for l in 1..=lines_per_check {
            h.source.add(
                "TmpTrn",
                vec![row(&[
                    ("TrnSeq", RawValue::I32(c * 100 + l)),
                    ("CheckNo", RawValue::I32(c)),
                    ("ItemPrice", dec(&(1000 * l).to_string())),
                ])],
            );
        }
    }
    h
}

fn check(no: i32) -> impl Fn(&super::source::VendorRow) -> bool {
    move |r| int(r, "CheckNo") == Some(i64::from(no))
}

#[test]
fn idle_cycle_reads_no_rows_but_the_first_cycle_reads_everything() {
    let h = site(20, 5, 30);
    let e = h.engine();

    let first = e.run_open_checks(&bg()).unwrap();
    let idle = e.run_open_checks(&bg()).unwrap();

    assert!(first.open_full_read);
    assert_eq!(first.open_rows_read, 20 + 20 * 5);
    assert!(!idle.open_full_read);
    assert_eq!(
        idle.open_rows_read, 0,
        "only the per-check signature is read when nothing changed"
    );
    assert_eq!(idle.batches, 0);
}

#[test]
fn one_changed_check_reads_only_that_check_and_sends_only_its_changes() {
    let h = site(20, 5, 30);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();

    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(703),
        "ItemPrice",
        dec("9999"),
    );
    let report = e.run_open_checks(&bg()).unwrap();

    assert!(
        report.open_rows_read <= 2 * (1 + 5) + 6,
        "the changed check is read (and re-read once to stabilise): {}",
        report.open_rows_read
    );
    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
    assert!(h.sink.rows("TmpInvoice").is_empty());
}

#[test]
fn new_check_is_picked_up_between_full_reads() {
    let h = site(2, 5, 30);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();

    h.source.add(
        "TmpInvoice",
        vec![row(&[
            ("CheckNo", RawValue::I32(99)),
            ("OpenTime", local(0, 10)),
            ("SubTotal", dec("1")),
        ])],
    );
    h.source.add(
        "TmpTrn",
        vec![row(&[
            ("TrnSeq", RawValue::I32(9901)),
            ("CheckNo", RawValue::I32(99)),
            ("ItemPrice", dec("1")),
        ])],
    );
    let report = e.run_open_checks(&bg()).unwrap();

    assert!(!report.open_full_read);
    assert_eq!(h.sink.rows("TmpInvoice").len(), 1);
    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
}

#[test]
fn vanished_check_is_still_tombstoned_after_confirmation_without_a_full_read() {
    let h = site(2, 5, 30);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();

    h.source.remove("TmpInvoice", check(2));
    h.source.remove("TmpTrn", check(2));
    h.source
        .add("Invoice", vec![row(&[("CheckNo", RawValue::I32(2))])]);
    e.run_open_checks(&bg()).unwrap();
    assert!(
        h.sink.tombstones("TmpInvoice").is_empty(),
        "one missing poll is not enough"
    );
    let second = e.run_open_checks(&bg()).unwrap();

    assert!(!second.open_full_read);
    let t = h.sink.tombstones("TmpInvoice");
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].reason.as_deref(), Some("closed"));
    assert_eq!(h.sink.tombstones("TmpTrn").len(), 5);
}

#[test]
fn periodic_full_read_heals_a_change_the_signature_missed() {
    let h = site(2, 5, 3);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();

    // A signature collision: the row changes but the source keeps reporting the old signature.
    let frozen = h.source.live_signatures("TmpTrn", "CheckNo");
    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(101),
        "ItemPrice",
        dec("7777"),
    );
    h.source
        .frozen_signatures
        .lock()
        .unwrap()
        .push(("TmpTrn".to_owned(), frozen));

    assert_eq!(e.run_open_checks(&bg()).unwrap().batches, 0);
    assert_eq!(e.run_open_checks(&bg()).unwrap().batches, 0);
    let full = e.run_open_checks(&bg()).unwrap();

    assert!(full.open_full_read);
    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
}

#[test]
fn source_without_signatures_falls_back_to_a_full_read_every_cycle() {
    let h = site(2, 5, 30);
    *h.source.no_signatures.lock().unwrap() = true;
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();

    let second = e.run_open_checks(&bg()).unwrap();

    assert!(second.open_full_read);
    assert_eq!(second.open_rows_read, 2 + 10);
    assert_eq!(second.batches, 0);
}

#[test]
fn disabled_two_phase_reads_everything_every_cycle() {
    let h = site(2, 5, 1);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();

    let second = e.run_open_checks(&bg()).unwrap();

    assert!(second.open_full_read);
    assert_eq!(h.source.signature_query_count(), 0);
}

#[test]
fn a_reset_of_the_open_stream_forgets_the_signatures() {
    let h = site(2, 5, 30);
    let e = h.engine();
    let ctx = Ctx::background();
    e.run_open_checks(&ctx).unwrap();
    assert!(!e.run_open_checks(&ctx).unwrap().open_full_read);

    assert!(e.reset_streams(&["open".to_owned()], &ctx).unwrap());
    let after_stream_reset = e.run_open_checks(&ctx).unwrap();
    e.reset(&ctx).unwrap();
    let after_reset = e.run_open_checks(&ctx).unwrap();

    assert!(after_stream_reset.open_full_read);
    assert!(after_reset.open_full_read);
    assert_eq!(after_reset.open_rows_read, 2 + 10);
    assert!(
        after_reset.batches > 0,
        "the reset state is filled again from the full read"
    );
}

#[test]
fn a_forced_check_is_read_even_when_its_signature_did_not_move() {
    // RT-1309: an order command just wrote check 2; the source still reports the old
    // signature (a collision), yet the nudge's forced read sends the row at once.
    let h = site(3, 5, 30);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();
    let frozen = h.source.live_signatures("TmpTrn", "CheckNo");
    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(203),
        "ItemPrice",
        dec("4242"),
    );
    h.source
        .frozen_signatures
        .lock()
        .unwrap()
        .push(("TmpTrn".to_owned(), frozen));
    assert_eq!(e.run_open_checks(&bg()).unwrap().batches, 0);

    e.force_open_check("2");
    let forced = e.run_open_checks(&bg()).unwrap();

    assert!(!forced.open_full_read);
    assert!(forced.batches > 0);
    assert_eq!(
        h.sink.rows("TmpTrn").len(),
        1,
        "the row command wrote, alone"
    );
    assert!(
        forced.open_rows_read <= 3 * (1 + 5),
        "only the forced check is read: {}",
        forced.open_rows_read
    );
    h.sink.clear();
    assert_eq!(
        e.run_open_checks(&bg()).unwrap().open_rows_read,
        0,
        "the force is used once"
    );
}

#[test]
fn one_cycle_sends_the_changes_of_every_open_table_of_a_check() {
    let h = site(3, 5, 30);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();

    h.source.update(
        "TmpTrn",
        |r| int(r, "TrnSeq") == Some(102),
        "ItemPrice",
        dec("1234"),
    );
    h.source
        .update("TmpInvoice", check(1), "SubTotal", dec("61234"));
    e.run_open_checks(&bg()).unwrap();

    assert_eq!(h.sink.rows("TmpTrn").len(), 1);
    assert_eq!(h.sink.rows("TmpInvoice").len(), 1);
}

#[test]
fn a_pass_reports_the_time_of_each_phase_and_of_each_table_signature() {
    let h = site(2, 1, 30);
    let e = h.engine();

    let report = e.run_open_checks(&bg()).unwrap();

    let phases: Vec<&str> = report.open_phases.keys().map(String::as_str).collect();
    assert_eq!(
        phases,
        [
            "emit",
            "read",
            "shadow",
            "sig:TmpInvoice",
            "sig:TmpTrn",
            "stabilize",
            "vanished"
        ]
    );
}

/// A site whose TmpTrn signature is slow, with the reuse rules on.
fn slow_trn_site(reuse: u32) -> Harness {
    let mut h = site(2, 1, 1000);
    h.options.open_slow_signature = Some(Duration::from_millis(15));
    h.options.open_slow_reuse = reuse;
    h.source
        .slow_signatures
        .lock()
        .unwrap()
        .push(("TmpTrn".to_owned(), Duration::from_millis(30)));
    h
}

#[test]
fn a_slow_signature_is_reused_while_the_fast_tables_are_signed_every_cycle() {
    let h = slow_trn_site(1000);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    let before = h.source.signature_query_count();

    let idle = e.run_open_checks(&bg()).unwrap();

    assert_eq!(
        h.source.signature_query_count() - before,
        1,
        "TmpInvoice only"
    );
    assert_eq!(idle.open_rows_read, 0);
    assert!(!idle.open_phases.contains_key("sig:TmpTrn"));
}

#[test]
fn a_slow_signature_is_taken_again_once_its_reuse_time_has_passed() {
    let h = slow_trn_site(1);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    // Far past the cost (30 ms), which sleep overshoot on a loaded machine can stretch.
    std::thread::sleep(Duration::from_millis(250));
    let before = h.source.signature_query_count();

    e.run_open_checks(&bg()).unwrap();

    assert_eq!(h.source.signature_query_count() - before, 2);
}

#[test]
fn full_reads_keep_their_minimum_distance_in_time() {
    let mut h = site(2, 1, 2);
    h.options.open_full_read_min_interval = Duration::from_secs(3600);
    let e = h.engine();

    assert!(e.run_open_checks(&bg()).unwrap().open_full_read);
    for _ in 0..3 {
        assert!(!e.run_open_checks(&bg()).unwrap().open_full_read);
    }
}

#[test]
fn a_vanished_check_waits_the_minimum_window_besides_the_confirmation_polls() {
    let mut h = site(2, 1, 1000);
    h.options.open_vanish_min_window = Duration::from_millis(60);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    h.sink.clear();
    h.source.remove("TmpInvoice", check(2));
    h.source.remove("TmpTrn", check(2));

    for _ in 0..3 {
        e.run_open_checks(&bg()).unwrap();
    }
    assert!(h.sink.tombstones("TmpInvoice").is_empty(), "too soon");

    std::thread::sleep(Duration::from_millis(70));
    e.run_open_checks(&bg()).unwrap();
    assert_eq!(h.sink.tombstones("TmpInvoice").len(), 1);
}

#[test]
fn a_slow_signature_is_reused_for_at_least_the_minimum_time() {
    let mut h = slow_trn_site(0);
    h.options.open_slow_min_reuse = Duration::from_secs(3600);
    let e = h.engine();
    e.run_open_checks(&bg()).unwrap();
    std::thread::sleep(Duration::from_millis(40));
    let before = h.source.signature_query_count();

    e.run_open_checks(&bg()).unwrap();

    assert_eq!(h.source.signature_query_count() - before, 1);
}
