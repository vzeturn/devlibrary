//! Hand fakes of the Change Tracking reader's ports (RT-1318 S9, shared since S10): a fake
//! database's Change Tracking, a fallback that records what it was asked, and a site over
//! the capture harness that tracks `Invoice` and `CGGroup`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::ct_reader::{
    CtChange, CtCycle, CtFallback, CtFallbackReason, CtOp, CtPort, CtQuery, CtReader,
    version_cursor,
};
use super::engine::CaptureEngine;
use super::error::{CaptureError, ErrorKind, Result};
use super::modes::CaptureModeSettings;
use super::source::VendorRow;
use super::state::StateCommit;
use super::test_support::*;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Change Tracking of a fake database: a current version, per-table minimum valid
/// versions and primary keys, and the recorded changes. `changes` answers like the real
/// statement: the range `(after, upto]` in version order, the first `limit` of it.
#[derive(Default)]
pub(super) struct FakeCt {
    pub(super) current: Mutex<Option<i64>>,
    pub(super) min_valid: Mutex<Vec<(String, i64)>>,
    pub(super) keys: Mutex<Vec<(String, Vec<String>)>>,
    pub(super) changes: Mutex<Vec<(String, CtChange)>>,
    pub(super) calls: Mutex<Vec<String>>,
    pub(super) queries: Mutex<Vec<CtQuery>>,
    /// `current_version` fails (the database cannot be reached).
    pub(super) fail_current: Mutex<bool>,
    /// Reading the changes of this table fails.
    pub(super) fail_changes: Mutex<Option<String>>,
    /// Changes come back newest first (a broken statement).
    pub(super) reversed: Mutex<bool>,
}

impl FakeCt {
    pub(super) fn track(&self, table: &str, key: &[&str], min_valid: i64) -> &Self {
        lock(&self.keys).push((
            table.to_owned(),
            key.iter().map(|k| (*k).to_owned()).collect(),
        ));
        lock(&self.min_valid).push((table.to_owned(), min_valid));
        self
    }

    pub(super) fn at(&self, version: i64) -> &Self {
        *lock(&self.current) = Some(version);
        self
    }

    pub(super) fn change(
        &self,
        table: &str,
        version: i64,
        op: CtOp,
        key: VendorRow,
        row: Option<VendorRow>,
    ) {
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

    pub(super) fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    pub(super) fn queries(&self) -> Vec<CtQuery> {
        lock(&self.queries).clone()
    }

    fn log(&self, call: String) {
        lock(&self.calls).push(call);
    }
}

impl CtPort for FakeCt {
    fn current_version(&self, _ctx: &Ctx) -> Result<Option<i64>> {
        self.log("current".to_owned());
        if *lock(&self.fail_current) {
            return Err(CaptureError::new(ErrorKind::Io, "database unreachable"));
        }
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
        if lock(&self.fail_changes).as_deref() == Some(q.table.as_str()) {
            return Err(CaptureError::new(ErrorKind::Io, "changes unreadable"));
        }
        let mut found: Vec<CtChange> = lock(&self.changes)
            .iter()
            .filter(|(t, c)| *t == q.table && c.version > q.after && c.version <= q.upto)
            .map(|(_, c)| c.clone())
            .collect();
        // Stable: changes of one version keep the order they were made in (the key order).
        found.sort_by_key(|c| c.version);
        if let Some(n) = q.limit {
            found.truncate(n);
        }
        if *lock(&self.reversed) {
            found.reverse();
        }
        Ok(found)
    }
}

#[derive(Default)]
pub(super) struct FakeFallback {
    pub(super) asked: Mutex<Vec<(String, CtFallbackReason)>>,
    pub(super) fail: Mutex<bool>,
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

/// The capture harness whose database tracks `Invoice` (key `CheckNo`) and `CGGroup`
/// (key `CGGroupCode`), both since version 0.
pub(super) struct Site {
    pub(super) h: Harness,
    pub(super) ct: Arc<FakeCt>,
    pub(super) fallback: Arc<FakeFallback>,
}

impl Site {
    pub(super) fn new() -> Site {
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

    pub(super) fn reader(&self, enabled: bool, tables: &[&str]) -> CtReader {
        self.reader_with(enabled, self.fallback.clone(), tables)
    }

    pub(super) fn reader_with(
        &self,
        enabled: bool,
        fallback: Arc<dyn CtFallback>,
        tables: &[&str],
    ) -> CtReader {
        CtReader::new(
            enabled,
            self.ct.clone(),
            fallback,
            tables.iter().map(|t| (*t).to_owned()).collect(),
        )
    }

    /// An engine with capture modes over `settings`.
    pub(super) fn modes_engine(&self, settings: &CaptureModeSettings) -> CaptureEngine {
        self.h.engine().with_change_tracking(settings)
    }

    pub(super) fn store(&self, table: &str, version: i64) {
        let mut c = StateCommit::default();
        c.cursors
            .insert(version_cursor(table), Some(version.to_string()));
        self.h.state.commit(&c, &bg()).unwrap();
    }

    pub(super) fn stored(&self, table: &str) -> Option<String> {
        self.h
            .state
            .get_cursor(&version_cursor(table), &bg())
            .unwrap()
    }

    /// One cycle on a new engine without capture modes (S9).
    pub(super) fn cycle(&self, reader: &CtReader) -> Result<CtCycle> {
        self.h.engine().run_change_tracking(reader, &bg())
    }

    /// An invoice change: inserted at `version` with check `check`.
    pub(super) fn invoice_at(&self, version: i64, check: i32) {
        self.ct.change(
            "Invoice",
            version,
            CtOp::Insert,
            key("CheckNo", RawValue::I32(check)),
            Some(invoice(check, "100")),
        );
    }
}

/// Settings with the flag on for `tables` (empty: every candidate).
pub(super) fn ct_on(tables: &[&str]) -> CaptureModeSettings {
    CaptureModeSettings {
        change_tracking: true,
        tables: tables.iter().map(|t| (*t).to_owned()).collect(),
        ..CaptureModeSettings::default()
    }
}

pub(super) fn invoice(check: i32, total: &str) -> VendorRow {
    row(&[
        ("CheckNo", RawValue::I32(check)),
        ("CloseTime", local(0, 10)),
        ("SubTotal", dec(total)),
    ])
}

pub(super) fn key(column: &str, value: RawValue) -> VendorRow {
    row(&[(column, value)])
}

/// The checks of the invoices sent, in order.
pub(super) fn sent_checks(h: &Harness) -> Vec<String> {
    h.sink
        .rows("Invoice")
        .iter()
        .map(|r| r.key.get("check_no").cloned().flatten().unwrap_or_default())
        .collect()
}
