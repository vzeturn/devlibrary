//! `fo.meal_package` and `pos.meal_check_post` contracts (`Wire/MealCheckStore.cs`, RT-1737 S117,
//! ADR 0233): the meal package (breakfast code) of the in-house folios of one room on a meal date,
//! read from the Front Office the way POS WIN's `sp_LoadMealCheck` does, and one used meal written
//! back to the POS WIN table `dbo.POSMealCheck` (or deleted again on a back-out).

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::contracts::wire::PosRevenueSummaryPayload;
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// Why a [`FoMealPackageResult`] has no packages, or why a post is refused.
pub mod meal_check_reasons {
    /// The RVC's `InterfaceDB` (else `SMILE_FO`) is not a plain name (a read also answers it when
    /// the database is not accessible; a post fails for a retry then).
    pub const DATABASE_INVALID: &str = "fo_database_invalid";
    /// The folio is not entitled to the package that day (an in-house folio without it, or a
    /// folio/package that no longer matches); a checked-out folio is written as a late post.
    pub const FOLIO_NOT_ENTITLED: &str = "meal_folio_not_entitled";
    /// The POS database has no `dbo.POSMealCheck` table.
    pub const TABLE_MISSING: &str = "meal_check_table_missing";
}

/// Values of [`PosMealCheckPostResult::outcome`].
pub mod meal_check_outcomes {
    /// A `dbo.POSMealCheck` row was written.
    pub const POSTED: &str = "posted";
    /// The row of the reversed post was deleted.
    pub const DELETED: &str = "deleted";
    /// A reversal with nothing to delete: its post wrote no row, or the row is already gone
    /// (then with the `Seq` it looked for).
    pub const NOTHING_POSTED: &str = "nothing_posted";
}

/// Payload of `fo.meal_package` (`FoMealPackagePayload`): the meal packages of the folios in
/// house in room `room` of RVC `rvc` for `meal_date` (`yyyy-MM-dd`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealPackagePayload {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// Room code.
    pub room: String,
    /// Meal date, `yyyy-MM-dd`.
    pub meal_date: String,
}

impl FoMealPackagePayload {
    /// `MaxRoom`: `Folio.RoomCode` width.
    pub const MAX_ROOM: usize = 10;

    /// One aggregate per read: `fo-meal:{rvc}:{readId:N}`.
    pub fn aggregate_key(rvc: i32, read_id: Uuid) -> String {
        format!("fo-meal:{rvc}:{}", read_id.simple())
    }

    /// The validation problem, `None` when valid (`FoMealPackagePayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc <= 0 {
            return Some("rvc must be positive");
        }
        if !(1..=Self::MAX_ROOM).contains(&utf16_len(self.room.trim())) {
            return Some("room must be 1..10 characters");
        }
        if PosRevenueSummaryPayload::try_day(&self.meal_date).is_none() {
            return Some("meal_date must be yyyy-MM-dd");
        }
        None
    }
}

impl WireJson for FoMealPackagePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("room").string(&self.room);
        w.key("meal_date").string(&self.meal_date);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealPackagePayload {
            rvc: o.int("rvc")?,
            room: o.string("room")?,
            meal_date: o.string("meal_date")?,
        })
    }
}

/// One folio's meal package (`FoMealPackage`): `Folio` joined to its active `BreakfastCode`.
/// `entitled` is the vendor count: `NumGuestBF + NumChildBF`, or `NumAdult + NumChild` when
/// both are 0. No guest name is read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealPackage {
    /// Folio number.
    pub folio_num: i64,
    /// Room code of the folio.
    pub room_no: String,
    /// Breakfast (meal package) code.
    pub package_code: String,
    /// Package description, decoded from TCVN3.
    pub package_name: String,
    /// Meals the folio is entitled to.
    pub entitled: i32,
}

impl WireJson for FoMealPackage {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("folio_num").int(self.folio_num);
        w.key("room_no").string(&self.room_no);
        w.key("package_code").string(&self.package_code);
        w.key("package_name").string(&self.package_name);
        w.key("entitled").int(self.entitled.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealPackage {
            folio_num: o.int("folio_num")?,
            room_no: o.string("room_no")?,
            package_code: o.string("package_code")?,
            package_name: o.string("package_name")?,
            entitled: o.int("entitled")?,
        })
    }
}

/// Result of `fo.meal_package` (`FoMealPackageResult`): the packages, or a [`meal_check_reasons`]
/// value when the Front Office could not be read (never an error).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealPackageResult {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// The entitled packages, one per folio.
    pub packages: Vec<FoMealPackage>,
    /// Why nothing could be read or answered (`meal_check_reasons`), when so.
    pub reason: Option<String>,
}

impl WireJson for FoMealPackageResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("packages");
        json::write_items(w, &self.packages);
        json::opt_str(w, "reason", &self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealPackageResult {
            rvc: o.int("rvc")?,
            packages: o.list("packages", json::item)?,
            reason: o.opt_string("reason")?,
        })
    }
}

/// Payload of `pos.meal_check_post` (`PosMealCheckPostPayload`): one used meal of cloud usage row
/// `usage_id` written to `dbo.POSMealCheck`; with `reverses` (the posting command) the row that
/// command wrote is deleted instead (POS WIN deletes the row on a back-out).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosMealCheckPostPayload {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// Cloud usage id of the meal (aggregate key part).
    pub usage_id: i64,
    /// Meal date, `yyyy-MM-dd`.
    pub meal_date: String,
    /// Meal period of the use.
    pub meal_period: i32,
    /// Folio number.
    pub folio_num: i64,
    /// Breakfast (meal package) code.
    pub package_code: String,
    /// Meals used.
    pub qty: i32,
    /// Transaction code of the meal.
    pub trn_code: i32,
    /// Transaction sub code of the meal.
    pub trn_sub: i32,
    /// Clerk who served the meal.
    pub clerk: String,
    /// The command id of the post this one reverses, for a reversal.
    pub reverses: Option<Uuid>,
}

impl PosMealCheckPostPayload {
    /// `MaxPackageCode`: `POSMealCheck.SPCode` width.
    pub const MAX_PACKAGE_CODE: usize = 30;
    /// `MaxClerk`: `POSMealCheck.PostBy` width.
    pub const MAX_CLERK: usize = 30;

    /// The post and its reversal share one aggregate, so a back-out never overtakes its post:
    /// `meal-check:{rvc}:{usageId}`.
    pub fn aggregate_key(rvc: i32, usage_id: i64) -> String {
        format!("meal-check:{rvc}:{usage_id}")
    }

    /// The validation problem, `None` when valid (`PosMealCheckPostPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc <= 0 || self.usage_id <= 0 || self.folio_num <= 0 {
            return Some("rvc, usage_id and folio_num must be positive");
        }
        if PosRevenueSummaryPayload::try_day(&self.meal_date).is_none() || self.meal_period < 0 {
            return Some("meal_date must be yyyy-MM-dd and meal_period not negative");
        }
        if !(1..=Self::MAX_PACKAGE_CODE).contains(&utf16_len(self.package_code.trim())) {
            return Some("package_code must be 1..30 characters");
        }
        if !(1..=99).contains(&self.qty) {
            return Some("qty must be 1..99");
        }
        if !(1..=Self::MAX_CLERK).contains(&utf16_len(self.clerk.trim())) {
            return Some("clerk must be 1..30 characters");
        }
        None
    }
}

impl WireJson for PosMealCheckPostPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("usage_id").int(self.usage_id);
        w.key("meal_date").string(&self.meal_date);
        w.key("meal_period").int(self.meal_period.into());
        w.key("folio_num").int(self.folio_num);
        w.key("package_code").string(&self.package_code);
        w.key("qty").int(self.qty.into());
        w.key("trn_code").int(self.trn_code.into());
        w.key("trn_sub").int(self.trn_sub.into());
        w.key("clerk").string(&self.clerk);
        if let Some(r) = self.reverses {
            w.key("reverses").string(&r.to_string());
        }
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosMealCheckPostPayload {
            rvc: o.int("rvc")?,
            usage_id: o.int("usage_id")?,
            meal_date: o.string("meal_date")?,
            meal_period: o.int("meal_period")?,
            folio_num: o.int("folio_num")?,
            package_code: o.string("package_code")?,
            qty: o.int("qty")?,
            trn_code: o.int("trn_code")?,
            trn_sub: o.int("trn_sub")?,
            clerk: o.string("clerk")?,
            reverses: o.opt_guid("reverses")?,
        })
    }
}

/// Result of `pos.meal_check_post` (`PosMealCheckPostResult`): one of [`meal_check_outcomes`] and
/// the `POSMealCheck.Seq` written or deleted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosMealCheckPostResult {
    /// What the write did (`meal_check_outcomes`).
    pub outcome: String,
    /// `POSMealCheck.Seq` of the row written or deleted, when there is one.
    pub seq: Option<i64>,
}

impl WireJson for PosMealCheckPostResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("outcome").string(&self.outcome);
        json::opt_int(w, "seq", self.seq);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosMealCheckPostResult {
            outcome: o.string("outcome")?,
            seq: o.opt_int("seq")?,
        })
    }
}
