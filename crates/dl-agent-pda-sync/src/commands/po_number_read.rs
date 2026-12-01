//! `pos.po_number_read` (RT-1501): the read-only look at `tmpInvoice.PONumber`, where
//! `order.po_number` (RT-1413) writes the guest of a check as `{room}-{name}`. The cloud has no
//! copy of the column, so the acceptance assistant asks the store; the agent masks every value
//! here before it answers ([`mask`]), so the raw text never leaves the store and is never
//! logged. No write transaction and no `Pda_SyncCommandLog` row; the SQL is in
//! `sql_po_number_read`.

use std::fmt;
use std::sync::Arc;

use super::error::Result;
use super::executor::{SiteCommandExecutor, reasons};
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::WireJson;
use crate::contracts::utf16_len;
use crate::contracts::wire::{
    PosPoNumberReadPayload, PosPoNumberReadResult, PosPoNumberRow, SyncCommand, SyncCommandResult,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

/// Longest room part kept in clear: a longer text before the first `-` is not a room.
pub const MAX_ROOM: usize = 10;

/// One `tmpInvoice` row as read, its value decoded but NOT masked. Its `Debug` never prints
/// the value.
#[derive(Clone, PartialEq, Eq)]
pub struct PoNumberRow {
    /// RVC.
    pub rvc_no: i32,
    /// Check number.
    pub check_no: i64,
    /// The decoded `PONumber` (empty when NULL): customer data, mask before it leaves.
    pub po_number: String,
}

impl fmt::Debug for PoNumberRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoNumberRow")
            .field("rvc_no", &self.rvc_no)
            .field("check_no", &self.check_no)
            .finish_non_exhaustive()
    }
}

/// What a [`PoNumberReadSource`] read, or the reason it refused (nothing was read then).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PoNumberRead {
    /// The refusing reason.
    pub refusal: Option<&'static str>,
    /// Newest change first.
    pub rows: Vec<PoNumberRow>,
}

impl PoNumberRead {
    /// A refused read.
    pub fn refused(reason: &'static str) -> Self {
        PoNumberRead {
            refusal: Some(reason),
            rows: Vec::new(),
        }
    }
}

/// Read seam of `pos.po_number_read`.
pub trait PoNumberReadSource: Send + Sync {
    /// At most `take` rows, newest change first: the row of `check_no` (even with an empty
    /// value), or without it the rows whose value is not empty.
    fn read(&self, check_no: Option<i64>, take: i32, ctx: &Ctx) -> Result<PoNumberRead>;
}

/// The masked form of a `PONumber`: trimmed; a leading room part (1..[`MAX_ROOM`] ASCII
/// letters or digits, at least one digit) up to the first `-` is kept and the rest is its
/// first character then one `*` per remaining character; any other value is masked whole
/// the same way, so a name that holds a `-` is never kept in clear.
pub fn mask(raw: &str) -> String {
    let text = raw.trim();
    if let Some((room, rest)) = text.split_once('-')
        && is_room(room)
    {
        return format!("{room}-{}", hide(rest));
    }
    hide(text)
}

fn is_room(part: &str) -> bool {
    (1..=MAX_ROOM).contains(&part.chars().count())
        && part.chars().all(|c| c.is_ascii_alphanumeric())
        && part.chars().any(|c| c.is_ascii_digit())
}

fn hide(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        std::iter::once(first).chain(chars.map(|_| '*')).collect()
    })
}

/// The wire row of `row`: masked value, trimmed length in UTF-16 units, blank or not.
pub fn masked(row: &PoNumberRow) -> PosPoNumberRow {
    let text = row.po_number.trim();
    PosPoNumberRow {
        rvc_no: row.rvc_no,
        check_no: row.check_no,
        po_number_masked: mask(text),
        length: i32::try_from(utf16_len(text)).unwrap_or(i32::MAX),
        empty: text.is_empty(),
    }
}

impl SiteCommandExecutor {
    /// Runs `pos.po_number_read`: reads one row more than the limit to tell `truncated`,
    /// masks every value and logs counts only. An error (cancellation, SQL) propagates: the
    /// command wrote nothing, so a redelivery reads again.
    pub(super) fn pos_po_number_read(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.po_number_reads.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a pos.po_number_read", PosPoNumberReadPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.read(p.check_no, p.limit + 1, ctx)?;
        if let Some(reason) = read.refusal {
            self.log.warn(
                "pos.po_number_read {Id} refused: {Reason}",
                &[Value::from(c.command_id), Value::from(reason)],
            );
            return Ok(self.reject(c, reason));
        }
        let limit = usize::try_from(p.limit).unwrap_or_default();
        let truncated = read.rows.len() > limit;
        let rows: Vec<PosPoNumberRow> = read.rows.iter().take(limit).map(masked).collect();
        self.log.info(
            "pos.po_number_read {Id}: reason {Reason}: {Rows} masked row(s), truncated {Truncated}",
            &[
                Value::from(c.command_id),
                p.reason.as_deref().map_or(Value::Null, Value::from),
                Value::from(rows.len()),
                Value::from(truncated),
            ],
        );
        let result = PosPoNumberReadResult { rows, truncated };
        Ok(self.applied(c, Some(result.to_element())))
    }
}

/// Convenience for the host: the store as a `PONumber` source.
pub fn source_of(store: &Arc<SqlSiteCommandStore>) -> Arc<dyn PoNumberReadSource> {
    store.clone()
}
