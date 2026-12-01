//! RT-1737 S117: the meal check reads the breakfast package of an in-house guest from the Front
//! Office (`fo.meal_package`) and writes each consumption back into the POS database's
//! `dbo.POSMealCheck` (`pos.meal_check_post`), the table POS WIN's meal check fills.
//!
//! The read follows the vendor `sp_LoadMealCheck`: a checked-in folio (`FolioStatus` 2) with
//! `IncludeBF` = 1 and an active `BreakfastCode`, staying over the meal date (after arrival, up
//! to departure); entitled = `NumGuestBF + NumChildBF`, or `NumAdult + NumChild` when that is 0.
//! It is SELECT-only like `fo.hotel_date` (no command-log row); a Front Office that cannot be read
//! is a reason in an Applied result. The write runs once (`run_once`): a post inserts one row
//! for the folio and package, a reversal (`reverses`) deletes exactly the row its post wrote.
//! A Front Office the login cannot reach (`HAS_DBACCESS` <> 1) is a retryable failure, not a
//! rejection, so the cloud retries the post until it lands or goes dead. A late post (the folio
//! checked out before the post ran) still writes the row from the folio id and package, without
//! the in-house filter, and warns so the row can be reconciled. A reversal whose row is already
//! gone answers `nothing_posted` and warns. The SQL is in `sql_meal_check`; the verbs run in
//! `executor/fo_reads.rs` (`fo.meal_package`, `fo.meal_groups`) and `executor/meal_check_post.rs`.

use std::sync::Arc;

use super::error::Result;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    CommandStatus, FoMealPackage, PosMealCheckPostPayload, PosMealCheckPostResult,
    SyncCommandResult, meal_check_outcomes as outcomes,
};
use crate::util::ctx::Ctx;

/// What a [`FoMealSource`] read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealRead {
    /// The entitled packages of the room on the meal date (one per folio).
    pub packages: Vec<FoMealPackage>,
    /// Why nothing could be read (`meal_check_reasons`).
    pub reason: Option<String>,
}

/// The RVC's Front Office database as the write sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MealFoDatabase {
    /// A plain name the login can use.
    Ready(String),
    /// The configured name is not a plain identifier: a permanent configuration fault.
    Invalid,
    /// A plain name the login cannot reach now (`HAS_DBACCESS` <> 1: offline, restoring, no
    /// access): retryable.
    Unreachable(String),
}

/// The `POSMealCheck` row a post wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MealCheckWrite {
    /// Its `Seq`.
    pub seq: i64,
    /// The folio was no longer in house: written from the folio id without the in-house filter.
    pub late: bool,
}

/// Read seam of `fo.meal_package` and `fo.meal_groups`.
pub trait FoMealSource: Send + Sync {
    /// The meal packages of `room` on `meal_date` (`yyyy-MM-dd`) in the RVC's Front Office.
    fn meal_packages(&self, rvc: i32, room: &str, meal_date: &str, ctx: &Ctx)
    -> Result<FoMealRead>;

    /// RT-1738 S121 (`fo.meal_groups`): the groups in house with a meal package on
    /// `meal_date`, every one or only `group_code`, and with `group_code` that group's entitled
    /// folios.
    fn meal_groups(
        &self,
        rvc: i32,
        meal_date: &str,
        group_code: Option<&str>,
        ctx: &Ctx,
    ) -> Result<super::meal_groups::FoMealGroupsRead>;
}

/// The writes of `pos.meal_check_post` inside the transaction of
/// [`super::SiteCommandStore::run_once`]. The Front Office database name is the only
/// interpolated text (checked, bracketed); every value is a parameter.
pub trait MealCheckUnit {
    /// True when the POS database has `dbo.POSMealCheck`.
    fn meal_table_exists(&mut self, ctx: &Ctx) -> Result<bool>;

    /// The RVC's Front Office database (`Para InterfaceDB`, else `SMILE_FO`) and whether the
    /// login can reach it.
    fn meal_fo_database(&mut self, rvc: i32, ctx: &Ctx) -> Result<MealFoDatabase>;

    /// Inserts the `POSMealCheck` row of the post, copying the guest and package from the Front
    /// Office: an in-house folio must be entitled to the package that day; a folio no longer in
    /// house (a late post) needs only the folio and its package. `None` when nothing matched.
    fn insert_meal_check(
        &mut self,
        database: &str,
        p: &PosMealCheckPostPayload,
        ctx: &Ctx,
    ) -> Result<Option<MealCheckWrite>>;

    /// Deletes the `POSMealCheck` row `seq` of the RVC and folio; answers the rows deleted.
    fn delete_meal_check(
        &mut self,
        seq: i64,
        p: &PosMealCheckPostPayload,
        ctx: &Ctx,
    ) -> Result<u64>;
}

/// The `Seq` a recorded post wrote: only an Applied `posted` result has one.
pub fn posted_seq(recorded: Option<&SyncCommandResult>) -> Option<i64> {
    let r = recorded?;
    if r.status != CommandStatus::Applied {
        return None;
    }
    let body = PosMealCheckPostResult::from_element(r.result.as_ref()?)?;
    (body.outcome == outcomes::POSTED)
        .then_some(body.seq)
        .flatten()
}

/// Convenience for the host: the store as a meal package source.
pub fn source_of(store: &Arc<SqlSiteCommandStore>) -> Arc<dyn FoMealSource> {
    store.clone()
}
