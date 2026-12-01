//! `fo.hotel_date` (RT-1610 S102): the POS business date of one RVC next to the Front Office
//! hotel date, for the close-day screen. A SELECT-only read like `fo.ar_search`: no write
//! transaction, no `Pda_SyncCommandLog` row (a redelivery reads again). A Front Office that is
//! off, unreachable or without a date is a reason in an Applied result, never a rejection; an
//! error (cancellation, SQL) propagates to the channel. The SQL is in `sql_fo_hotel_date`, the verb in `executor/fo_reads.rs`.

use std::sync::Arc;

use super::error::Result;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::wire::PosRevenueSummaryPayload;
use crate::util::ctx::Ctx;

/// What a [`FoHotelDateSource`] read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoHotelDateRead {
    /// The POS business date (`yyyy-MM-dd`).
    pub pos_date: Option<String>,
    /// The Front Office hotel date (`yyyy-MM-dd`).
    pub hotel_date: Option<String>,
    /// Why `hotel_date` is absent (`fo_hotel_date_reasons`).
    pub reason: Option<String>,
}

/// Read seam of `fo.hotel_date`.
pub trait FoHotelDateSource: Send + Sync {
    /// The POS and Front Office dates of `rvc`.
    fn read(&self, rvc: i32, ctx: &Ctx) -> Result<FoHotelDateRead>;
}

/// The POS business date of `Para` `CurYear`/`CurMonth`/`CurDay` as `yyyy-MM-dd`, `None`
/// when a part is unset or the three do not make a real calendar day.
pub fn pos_day(year: Option<i32>, month: Option<i32>, day: Option<i32>) -> Option<String> {
    let (y, m, d) = (year?, month?, day?);
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let text = format!("{y:04}-{m:02}-{d:02}");
    PosRevenueSummaryPayload::try_day(&text).map(|_| text)
}

/// Convenience for the host: the store as a hotel date source.
pub fn source_of(store: &Arc<SqlSiteCommandStore>) -> Arc<dyn FoHotelDateSource> {
    store.clone()
}
