//! RT-1318 S9: the Change Tracking reader over a hand fake of [`CtPort`] and the capture
//! harness (real catalog, in-memory state, collecting sink).

use std::sync::{Arc, Mutex, PoisonError};

use super::ct_reader::{
    CtChange, CtCycle, CtFallback, CtFallbackReason, CtOp, CtPort, CtQuery, CtReader,
    version_cursor,
};
use super::error::{CaptureError, ErrorKind, Result};
use super::source::VendorRow;
use super::state::StateCommit;
use super::test_support::*;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Change Tracking of a fake database: a current version, per-table minimum valid
/// versions and primary keys, and the recorded changes.
#[derive(Default)]
struct FakeCt {
    current: Mutex<Option<i64>>,
    min_valid: Mutex<Vec<(String, i64)>>,
    keys: Mutex<Vec<(String, Vec<String>)>>,
    changes: Mutex<Vec<(String, CtChange)>>,
    calls: Mutex<Vec<String>>,
    queries: Mutex<Vec<CtQuery>>,
}

impl FakeCt {
    fn track(&self, table: &str, key: &[&str], min_valid: i64) -> &Self {
        lock(&self.keys).push((
            table.to_owned(),
            key.iter().map(|k| (*k).to_owned()).collect(),
        ));
        lock(&self.min_valid).push((table.to_owned(), min_valid));
        self
    }

    fn at(&self, version: i64) -> &Self {
        *lock(&self.current) = Some(version);
        self
    }

    fn change(&self, table: &str, version: i64, op: CtOp, key: VendorRow, row: Option<VendorRow>) {
        lock(&self.changes).push((
            table.to_owned(),
            CtChange {
                version,
                op,
                key,
                row,
            },
        ));
    }

    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    fn log(&self, call: String) {
        lock(&self.calls).push(call);
    }
}

impl CtPort for FakeCt {
    fn current_version(&self, _ctx: &Ctx) -> Result<Option<i64>> {
        self.log("current".to_owned());
        Ok(*lock(&self.current))
    }

    fn min_valid_version(&self, table: &str, _ctx: &Ctx) -> Result<Option<i64>> {
        self.log(format!("min_valid:{table}"));
        Ok(lock(&self.min_valid)
            .iter()
            .find(|(t, _)| t == table)
            .map(|(_, v)| *v))
    }

    fn primary_key(&self, table: &str, _ctx: &Ctx) -> Result<Vec<String>> {
        self.log(format!("primary_key:{table}"));
        Ok(lock(&self.keys)
            .iter()
            .find(|(t, _)| t == table)
            .map(|(_, k)| k.clone())
            .unwrap_or_default())
    }

    fn changes(&self, q: &CtQuery, _ctx: &Ctx) -> Result<Vec<CtChange>> {
        self.log(format!("changes:{}", q.table));
        lock(&self.queries).push(q.clone());
        Ok(lock(&self.changes)
            .iter()
            .filter(|(t, c)| *t == q.table && c.version > q.after && c.version <= q.upto)
            .map(|(_, c)| c.clone())
            .collect())
    }
}

#[derive(Default)]
struct FakeFallback {
    asked: Mutex<Vec<(String, CtFallbackReason)>>,
    fail: Mutex<bool>,
}

impl CtFallback for FakeFallback {
    fn resync(&self, table: &str, reason: CtFallbackReason, _ctx: &Ctx) -> Result<()> {
        if *lock(&self.fail) {
            return Err(CaptureError::new(ErrorKind::Io, "resync queue unavailable"));
        }
        lock(&self.asked).push((table.to_owned(), reason));
        Ok(())
    }
}

struct Site {
    h: Harness,
    ct: Arc<FakeCt>,
    fallback: Arc<FakeFallback>,
}

impl Site {
    fn new() -> Site {
        let h = Harness::new();
        h.source.table("Invoice").table("CGGroup");
        let ct = Arc::new(FakeCt::default());
        ct.track("Invoice", &["CheckNo"], 0)
            .track("CGGroup", &["CGGroupCode"], 0);
        Site {
            h,
            ct,
            fallback: Arc::default(),
        }
    }

    fn reader(&self, enabled: bool, tables: &[&str]) -> CtReader {
        CtReader::new(
            enabled,
            self.ct.clone(),
            self.fallback.clone(),
            tables.iter().map(|t| (*t).to_owned()).collect(),
        )
    }

    fn store(&self, table: &str, version: i64) {
        let mut c = StateCommit::default();
        c.cursors
            .insert(version_cursor(table), Some(version.to_string()));
        self.h.state.commit(&c, &bg()).unwrap();
    }

    fn stored(&self, table: &str) -> Option<String> {
        self.h
            .state
            .get_cursor(&version_cursor(table), &bg())
            .unwrap()
    }

    fn cycle(&self, reader: &CtReader) -> Result<CtCycle> {
        self.h.engine().run_change_tracking(reader, &bg())
    }
}

fn invoice(check: i32, total: &str) -> VendorRow {
    row(&[
        ("CheckNo", RawValue::I32(check)),
        ("CloseTime", local(0, 10)),
        ("SubTotal", dec(total)),
    ])
}

fn key(column: &str, value: RawValue) -> VendorRow {
    row(&[(column, value)])
}

#[test]
fn with_the_flag_off_no_statement_is_ever_issued() {
    let site = Site::new();
    site.ct.at(9);
    site.store("Invoice", 1);
    let reader = site.reader(false, &["Invoice", "CGGroup"]);
    let out = site.cycle(&reader).unwrap();
    assert!(!out.moved && out.current_version.is_none());
    reader.run(&site.h.engine(), &bg(), &mut |e| panic!("{e}"));
    assert!(site.ct.calls().is_empty(), "{:?}", site.ct.calls());
    assert_eq!(site.h.source.query_count(), 0);
    assert!(site.h.sink.batches().is_empty());
    assert_eq!(site.stored("Invoice").as_deref(), Some("1"));
}

#[test]
fn a_moved_version_reads_the_changes_into_batches_and_commits_the_version() {
    let site = Site::new();
    site.store("Invoice", 4);
    site.ct.at(6);
    site.ct.change(
        "Invoice",
        5,
        CtOp::Insert,
        key("CheckNo", RawValue::I32(1)),
        Some(invoice(1, "100")),
    );
    site.ct.change(
        "Invoice",
        6,
        CtOp::Update,
        key("CheckNo", RawValue::I32(2)),
        Some(invoice(2, "50")),
    );
    let reader = site.reader(true, &["Invoice"]);
    let out = site.cycle(&reader).unwrap();
    assert!(out.moved);
    assert_eq!(out.current_version, Some(6));
    assert_eq!(out.read, vec!["Invoice".to_owned()]);
    let q = lock(&site.ct.queries)[0].clone();
    assert_eq!((q.after, q.upto), (4, 6));
    assert_eq!(q.key_columns, vec!["CheckNo".to_owned()]);
    let rows = site.h.sink.rows("Invoice");
    assert_eq!(rows.len(), 2);
    assert_eq!(site.stored("Invoice").as_deref(), Some("6"));
    // Per-hop stamps: detected when the move was seen, read when the rows reached the writer.
    for b in site.h.sink.batches() {
        let detected = b.hops.t_detected.expect("t_detected");
        assert!(b.hops.t_read.is_some_and(|r| r >= detected), "{:?}", b.hops);
        assert_eq!(b.hops.t_sent, None);
    }
}

#[test]
fn an_unmoved_version_costs_one_statement() {
    let site = Site::new();
    site.store("Invoice", 4);
    site.ct.at(5);
    site.ct.change(
        "Invoice",
        5,
        CtOp::Insert,
        key("CheckNo", RawValue::I32(1)),
        Some(invoice(1, "100")),
    );
    let reader = site.reader(true, &["Invoice"]);
    assert!(site.cycle(&reader).unwrap().moved);
    let before = site.ct.calls().len();
    let out = site.cycle(&reader).unwrap();
    assert!(!out.moved);
    assert_eq!(site.ct.calls()[before..], ["current".to_owned()]);
    assert_eq!(site.h.sink.batches().len(), 1);
}

#[test]
fn several_tables_keep_their_own_versions() {
    let site = Site::new();
    site.store("Invoice", 3);
    site.store("CGGroup", 7);
    site.ct.at(7);
    site.ct.change(
        "Invoice",
        6,
        CtOp::Insert,
        key("CheckNo", RawValue::I32(1)),
        Some(invoice(1, "100")),
    );
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    let out = site.cycle(&reader).unwrap();
    assert_eq!(out.read, vec!["Invoice".to_owned()]);
    assert!(
        !site.ct.calls().iter().any(|c| c == "changes:CGGroup"),
        "already at the current version"
    );

    site.ct.at(9);
    site.ct.change(
        "CGGroup",
        8,
        CtOp::Insert,
        key("CGGroupCode", RawValue::from("G1")),
        Some(row(&[("CGGroupCode", RawValue::from("G1"))])),
    );
    let out = site.cycle(&reader).unwrap();
    assert_eq!(out.read, vec!["Invoice".to_owned(), "CGGroup".to_owned()]);
    assert_eq!(site.h.sink.rows("CGGroup").len(), 1);
    assert_eq!(
        site.h.sink.rows("Invoice").len(),
        1,
        "an unchanged row is not sent again"
    );
    assert_eq!(site.stored("Invoice").as_deref(), Some("9"));
    assert_eq!(site.stored("CGGroup").as_deref(), Some("9"));
}

#[test]
fn a_delete_becomes_a_tombstone_of_its_key() {
    let site = Site::new();
    site.store("Invoice", 1);
    site.ct.at(2);
    site.ct.change(
        "Invoice",
        2,
        CtOp::Delete,
        key("CheckNo", RawValue::I32(42)),
        None,
    );
    let reader = site.reader(true, &["Invoice"]);
    site.cycle(&reader).unwrap();
    let tombs = site.h.sink.tombstones("Invoice");
    assert_eq!(tombs.len(), 1);
    assert_eq!(
        tombs[0].key.get("check_no").cloned().flatten().as_deref(),
        Some("42")
    );
    assert_eq!(tombs[0].reason.as_deref(), Some("deleted"));
    assert!(site.h.sink.rows("Invoice").is_empty());
}

#[test]
fn a_row_deleted_after_the_range_waits_for_its_delete() {
    let site = Site::new();
    site.store("Invoice", 1);
    site.ct.at(2);
    site.ct.change(
        "Invoice",
        2,
        CtOp::Update,
        key("CheckNo", RawValue::I32(3)),
        None,
    );
    let reader = site.reader(true, &["Invoice"]);
    let out = site.cycle(&reader).unwrap();
    assert!(site.h.sink.batches().is_empty());
    assert!(
        out.report
            .notes
            .iter()
            .any(|n| n.contains("deletes come next cycle"))
    );
    assert_eq!(site.stored("Invoice").as_deref(), Some("2"));
}

#[test]
fn a_version_older_than_the_minimum_valid_falls_back_to_the_full_resync() {
    let site = Site::new();
    *lock(&site.ct.min_valid) = vec![("Invoice".to_owned(), 5), ("CGGroup".to_owned(), 0)];
    site.store("Invoice", 3);
    site.ct.at(8);
    let reader = site.reader(true, &["Invoice", "CGGroup"]);
    let out = site.cycle(&reader).unwrap();
    assert_eq!(
        out.fallbacks,
        vec!["Invoice".to_owned(), "CGGroup".to_owned()]
    );
    assert_eq!(
        *lock(&site.fallback.asked),
        vec![
            (
                "Invoice".to_owned(),
                CtFallbackReason::VersionTooOld {
                    stored: 3,
                    min_valid: 5
                }
            ),
            ("CGGroup".to_owned(), CtFallbackReason::NoVersion),
        ]
    );
    // The version read before the resync was asked for.
    assert_eq!(site.stored("Invoice").as_deref(), Some("8"));
    assert_eq!(site.stored("CGGroup").as_deref(), Some("8"));
    assert!(!site.ct.calls().iter().any(|c| c.starts_with("changes:")));
}

#[test]
fn a_failed_resync_request_keeps_the_old_version() {
    let site = Site::new();
    *lock(&site.fallback.fail) = true;
    site.ct.at(8);
    let reader = site.reader(true, &["Invoice"]);
    assert!(site.cycle(&reader).is_err());
    assert_eq!(site.stored("Invoice"), None);
    *lock(&site.fallback.fail) = false;
    site.cycle(&reader).unwrap();
    assert_eq!(site.stored("Invoice").as_deref(), Some("8"));
}

#[test]
fn the_version_is_committed_only_after_the_batch_is_in_the_outbox() {
    let site = Site::new();
    site.store("Invoice", 1);
    site.ct.at(2);
    site.ct.change(
        "Invoice",
        2,
        CtOp::Insert,
        key("CheckNo", RawValue::I32(1)),
        Some(invoice(1, "100")),
    );
    *lock(&site.h.sink.fail_after_batches) = Some(0);
    let reader = site.reader(true, &["Invoice"]);
    assert!(site.cycle(&reader).is_err());
    assert_eq!(
        site.stored("Invoice").as_deref(),
        Some("1"),
        "crash: re-read next cycle"
    );

    *lock(&site.h.sink.fail_after_batches) = None;
    let out = site.cycle(&reader).unwrap();
    assert!(
        out.moved,
        "a failed cycle does not count the version as seen"
    );
    assert_eq!(site.h.sink.rows("Invoice").len(), 1);
    assert_eq!(site.stored("Invoice").as_deref(), Some("2"));
}

#[test]
fn a_table_whose_primary_key_is_not_its_catalog_key_is_never_read() {
    let site = Site::new();
    *lock(&site.ct.keys) = vec![(
        "Invoice".to_owned(),
        vec!["CheckNo".to_owned(), "Extra".to_owned()],
    )];
    site.store("Invoice", 1);
    site.ct.at(2);
    let reader = site.reader(true, &["Invoice"]);
    assert_eq!(
        site.cycle(&reader).unwrap().ineligible,
        vec!["Invoice".to_owned()]
    );
    site.ct.at(3);
    site.cycle(&reader).unwrap();
    let calls = site.ct.calls();
    assert_eq!(
        calls.iter().filter(|c| *c == "primary_key:Invoice").count(),
        1,
        "cached"
    );
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("changes:") || c.starts_with("min_valid:"))
    );
}

#[test]
fn an_untracked_table_or_database_is_reported() {
    let site = Site::new();
    let reader = site.reader(true, &["Invoice"]);
    let out = site.cycle(&reader).unwrap();
    assert!(out.current_version.is_none());
    assert!(
        out.report
            .notes
            .iter()
            .any(|n| n.contains("off on the database"))
    );

    *lock(&site.ct.min_valid) = Vec::new();
    site.store("Invoice", 1);
    site.ct.at(2);
    assert_eq!(
        site.cycle(&reader).unwrap().not_tracked,
        vec!["Invoice".to_owned()]
    );
    assert!(lock(&site.fallback.asked).is_empty());
}

#[test]
fn the_poll_loop_ends_with_its_context_and_reports_failures() {
    let site = Site::new();
    site.ct.at(2);
    *lock(&site.fallback.fail) = true;
    let reader = site.reader(true, &["Invoice"]);
    let engine = site.h.engine();
    // The timeout only guards the test; the third failure ends the loop.
    let ctx = Ctx::background().with_timeout(std::time::Duration::from_secs(5));
    let started = std::time::Instant::now();
    let mut errors = 0;
    reader.run(&engine, &ctx, &mut |_| {
        errors += 1;
        if errors == 3 {
            ctx.cancel();
        }
    });
    assert_eq!(
        errors, 3,
        "each failed cycle is reported and the next one retries"
    );
    assert!(
        started.elapsed() >= 2 * super::ct_reader::CT_POLL_INTERVAL,
        "cycles are paced: {:?}",
        started.elapsed()
    );
}
