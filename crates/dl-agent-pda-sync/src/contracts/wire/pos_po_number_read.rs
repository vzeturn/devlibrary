//! `pos.po_number_read` contract (`Wire/PosPoNumberRead.cs`, RT-1501): the read-only look at
//! `tmpInvoice.PONumber`, where `order.po_number` (RT-1413) writes the guest of a check. The
//! agent masks every value before it answers, so the raw text never leaves the store.

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Payload of `pos.po_number_read` (`PosPoNumberReadPayload`): one check (listed even when
/// its value was cleared) or, without `check_no`, the newest non-empty values.
#[derive(Debug, Clone, PartialEq)]
pub struct PosPoNumberReadPayload {
    /// The check to read; `None` lists the newest non-empty values.
    pub check_no: Option<i64>,
    /// Most rows answered.
    pub limit: i32,
    /// Why the cloud asks.
    pub reason: Option<String>,
}

impl Default for PosPoNumberReadPayload {
    fn default() -> Self {
        PosPoNumberReadPayload {
            check_no: None,
            limit: Self::DEFAULT_LIMIT,
            reason: None,
        }
    }
}

impl PosPoNumberReadPayload {
    /// `DefaultLimit`: the .NET record's default, also used when the member is missing.
    pub const DEFAULT_LIMIT: i32 = 20;
    /// `MaxLimit`.
    pub const MAX_LIMIT: i32 = 50;
    /// Longest reason, in UTF-16 units.
    pub const MAX_REASON: usize = 300;
    /// Aggregate key of this command: reads never order against a bill.
    pub const AGGREGATE: &str = "pos-po-number";

    /// The validation problem, `None` when valid (`PosPoNumberReadPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.check_no.is_some_and(|n| n <= 0) {
            return Some("check_no must be positive");
        }
        if !(1..=Self::MAX_LIMIT).contains(&self.limit) {
            return Some("limit must be 1..50");
        }
        match &self.reason {
            Some(r) if utf16_len(r) > Self::MAX_REASON => {
                Some("reason must be at most 300 characters")
            }
            _ => None,
        }
    }
}

impl WireJson for PosPoNumberReadPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        json::opt_int(w, "check_no", self.check_no);
        w.key("limit").int(self.limit.into());
        json::opt_str(w, "reason", &self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosPoNumberReadPayload {
            check_no: o.opt_int("check_no")?,
            limit: o.int_or("limit", Self::DEFAULT_LIMIT)?,
            reason: o.opt_string("reason")?,
        })
    }
}

/// One masked `tmpInvoice` row (`PosPoNumberRow`): `length` is the unmasked, trimmed length
/// in UTF-16 units and `empty` says the column holds nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosPoNumberRow {
    /// RVC.
    pub rvc_no: i32,
    /// Check number.
    pub check_no: i64,
    /// The masked value (room kept, the rest as its first character and stars).
    pub po_number_masked: String,
    /// Unmasked length.
    pub length: i32,
    /// The column is NULL or blank.
    pub empty: bool,
}

impl WireJson for PosPoNumberRow {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("po_number_masked").string(&self.po_number_masked);
        w.key("length").int(self.length.into());
        w.key("empty").bool(self.empty);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosPoNumberRow {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            po_number_masked: o.string("po_number_masked")?,
            length: o.int("length")?,
            empty: o.bool("empty")?,
        })
    }
}

/// Result of `pos.po_number_read` (`PosPoNumberReadResult`): newest change first;
/// `truncated` when more rows matched than the limit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosPoNumberReadResult {
    /// The masked rows.
    pub rows: Vec<PosPoNumberRow>,
    /// More rows matched.
    pub truncated: bool,
}

impl WireJson for PosPoNumberReadResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rows");
        json::write_items(w, &self.rows);
        w.key("truncated").bool(self.truncated);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosPoNumberReadResult {
            rows: o.list("rows", json::item)?,
            truncated: o.bool("truncated")?,
        })
    }
}
