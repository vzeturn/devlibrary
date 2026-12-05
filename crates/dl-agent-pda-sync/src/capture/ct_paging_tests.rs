//! RT-1318 S10: the paged read of the changes (the version committed per page) and the
//! fallback to the full resync, stored in a real outbox.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::ct_reader::CtFallback;
use super::ct_test_support::*;
use super::ct_wiring::StreamResync;
use super::sinks_bridge::OutboxBatchStore;
use crate::outbox::SqliteOutbox;
use crate::reporting::log::Logger;

/// Invoices 1..=7 inserted at versions 2..=8, one per version; `Invoice` read up to 1.
/// The harness pages 3 changes at a time.
fn seven_versions(site: &Site) {
    for v in 2..=8 {
        site.invoice_at(v, i32::try_from(v - 1).unwrap());
    }
    site.store("Invoice", 1);
    site.ct.at(8);
}

fn ranges(site: &Site) -> Vec<(i64, i64, Option<usize>)> {
    site.ct
        .queries()
        .iter()
        .map(|q| (q.after, q.upto, q.limit))
        .collect()
}

fn checks(n: i32) -> Vec<String> {
    (1..=n).map(|c| c.to_string()).collect()
}

#[test]
fn each_page_commits_the_version_it_is_complete_up_to() {
    let site = Site::new();
    seven_versions(&site);
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert_eq!(out.read, ["Invoice"]);
    assert_eq!(out.pages, 4);
    // A full page is complete only below its last version: that version is read again.
    assert_eq!(
        ranges(&site),
        [
            (1, 8, Some(3)),
            (3, 8, Some(3)),
            (5, 8, Some(3)),
            (7, 8, Some(3))
        ]
    );
    assert_eq!(site.h.sink.batches().len(), 4, "one batch per page");
    assert_eq!(sent_checks(&site.h), checks(7));
    assert_eq!(site.stored("Invoice").as_deref(), Some("8"));
}

#[test]
fn a_crash_between_pages_reads_again_only_the_page_not_committed() {
    let site = Site::new();
    seven_versions(&site);
    *lock(&site.h.sink.fail_after_batches) = Some(2);
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert_eq!(out.failed[0].0, "Invoice");
    assert_eq!(
        site.stored("Invoice").as_deref(),
        Some("5"),
        "two pages committed"
    );
    assert_eq!(sent_checks(&site.h), checks(4));

    // The agent restarts: a new reader starts from the committed version.
    *lock(&site.h.sink.fail_after_batches) = None;
    let before = site.ct.queries().len();
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert_eq!(out.read, ["Invoice"]);
    assert_eq!(ranges(&site)[before..], [(5, 8, Some(3)), (7, 8, Some(3))]);
    assert_eq!(sent_checks(&site.h), checks(7), "nothing sent twice");
    assert_eq!(site.stored("Invoice").as_deref(), Some("8"));
}

#[test]
fn a_version_with_more_changes_than_a_page_is_read_in_one_page() {
    let site = Site::new();
    for check in 1..=4 {
        site.invoice_at(2, check);
    }
    site.invoice_at(3, 5);
    site.store("Invoice", 1);
    site.ct.at(3);
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert_eq!(
        ranges(&site),
        [(1, 3, Some(3)), (1, 2, None), (2, 3, Some(3))]
    );
    assert_eq!(out.pages, 3);
    assert!(
        out.report
            .notes
            .iter()
            .any(|n| n.contains("version 2") && n.contains("read in one page")),
        "{:?}",
        out.report.notes
    );
    assert_eq!(sent_checks(&site.h), checks(5));
    assert_eq!(site.stored("Invoice").as_deref(), Some("3"));
}

#[test]
fn changes_out_of_version_order_fail_the_table_and_keep_its_version() {
    let site = Site::new();
    site.invoice_at(2, 1);
    site.invoice_at(3, 2);
    site.store("Invoice", 1);
    site.ct.at(3);
    *lock(&site.ct.reversed) = true;
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert!(
        out.failed[0].1.message.contains("out of version order"),
        "{:?}",
        out.failed
    );
    assert!(site.h.sink.batches().is_empty());
    assert_eq!(site.stored("Invoice").as_deref(), Some("1"));
}

#[test]
fn a_spent_cycle_budget_leaves_the_table_behind_after_one_page() {
    let mut site = Site::new();
    site.h.options.budget.max_cycle_duration = Duration::from_nanos(1);
    seven_versions(&site);
    let reader = site.reader(true, &["Invoice"]);
    let out = site.cycle(&reader).unwrap();
    assert_eq!(out.behind, ["Invoice"]);
    assert_eq!(out.pages, 1);
    assert_eq!(site.stored("Invoice").as_deref(), Some("3"));
    // Not caught up: the next cycle goes on although the version did not move.
    let out = site.cycle(&reader).unwrap();
    assert!(out.moved);
    assert_eq!(out.behind, ["Invoice"]);
    assert_eq!(site.stored("Invoice").as_deref(), Some("5"));
}

/// A fresh outbox file of this test.
fn outbox_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pda-ct-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("outbox.db")
}

#[test]
fn the_first_start_stores_the_resync_request_then_reads_from_the_version_before_it() {
    let site = Site::new();
    let path = outbox_path("first-start");
    site.invoice_at(4, 1);
    site.ct.at(5);
    {
        let outbox = Arc::new(SqliteOutbox::open(&path, i64::MAX, &Logger::none()).unwrap());
        let resync: Arc<dyn CtFallback> = Arc::new(StreamResync::new(Arc::new(
            OutboxBatchStore::new(outbox, None),
        )));
        let out = site
            .cycle(&site.reader_with(true, resync, &["Invoice"]))
            .unwrap();
        assert_eq!(out.fallbacks, ["Invoice"]);
        assert!(site.ct.queries().is_empty(), "the resync sends version 4");
    }
    // Durable before the reader went on: a new process sees the request.
    let reopened = SqliteOutbox::open(&path, i64::MAX, &Logger::none()).unwrap();
    assert_eq!(reopened.pending_stream_resnapshot().unwrap(), ["Invoice"]);
    drop(reopened);
    assert_eq!(
        site.stored("Invoice").as_deref(),
        Some("5"),
        "the version read before the request"
    );

    site.invoice_at(6, 2);
    site.ct.at(6);
    let out = site.cycle(&site.reader(true, &["Invoice"])).unwrap();
    assert_eq!(out.read, ["Invoice"]);
    assert_eq!(ranges(&site), [(5, 6, Some(3))]);
    assert_eq!(sent_checks(&site.h), ["2"]);
    assert!(lock(&site.fallback.asked).is_empty());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_resync_is_not_asked_for_once_the_session_is_cancelled() {
    let path = outbox_path("cancelled");
    let outbox = Arc::new(SqliteOutbox::open(&path, i64::MAX, &Logger::none()).unwrap());
    let resync = StreamResync::new(Arc::new(OutboxBatchStore::new(outbox.clone(), None)));
    let ctx = crate::util::ctx::Ctx::background().child();
    ctx.cancel();
    let err = resync
        .resync(
            "Invoice",
            super::ct_reader::CtFallbackReason::NoVersion,
            &ctx,
        )
        .unwrap_err();
    assert!(err.is_cancelled());
    assert!(outbox.pending_stream_resnapshot().unwrap().is_empty());
    // The resync holds a clone of the outbox; Windows keeps an open file from being removed.
    drop(resync);
    drop(outbox);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
