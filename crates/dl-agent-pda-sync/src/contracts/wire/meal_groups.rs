//! `fo.meal_groups` contract (`Wire/MealCheckGroups.cs`, RT-1738 S121, ADR 0235): the Front
//! Office groups in house with a meal package on a meal date (POS WIN `frmGetFOGroup`, "Search
//! Front Office Group"), and with `group_code` the entitled folios of that one group, so the meal
//! check of a GROUP consumes the group's entitlement like a room's. Read only, no guest name.

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::contracts::wire::{FoMealPackage, PosRevenueSummaryPayload};
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// Payload of `fo.meal_groups` (`FoMealGroupsPayload`): without `group_code` the groups of RVC
/// `rvc` whose code or name matches `query` (empty: every group); with `group_code` that group
/// and its entitled folios on `meal_date` (`yyyy-MM-dd`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealGroupsPayload {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// Meal date, `yyyy-MM-dd`.
    pub meal_date: String,
    /// Group code or name to search; empty lists every group.
    pub query: String,
    /// Group code.
    pub group_code: Option<String>,
}

impl FoMealGroupsPayload {
    /// `MaxQuery`: the search box of `frmGetFOGroup`.
    pub const MAX_QUERY: usize = 40;
    /// `MaxGroupCode`: `GroupFolio.GroupCode` width.
    pub const MAX_GROUP_CODE: usize = 20;
    /// `MaxGroups`: the most groups a search answers.
    pub const MAX_GROUPS: usize = 50;

    /// One aggregate per read: `fo-meal-group:{rvc}:{readId:N}`.
    pub fn aggregate_key(rvc: i32, read_id: Uuid) -> String {
        format!("fo-meal-group:{rvc}:{}", read_id.simple())
    }

    /// The validation problem, `None` when valid (`FoMealGroupsPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc <= 0 {
            return Some("rvc must be positive");
        }
        if PosRevenueSummaryPayload::try_day(&self.meal_date).is_none() {
            return Some("meal_date must be yyyy-MM-dd");
        }
        if utf16_len(self.query.trim()) > Self::MAX_QUERY {
            return Some("query must be at most 40 characters");
        }
        if let Some(code) = &self.group_code
            && !(1..=Self::MAX_GROUP_CODE).contains(&utf16_len(code.trim()))
        {
            return Some("group_code must be 1..20 characters");
        }
        None
    }
}

impl WireJson for FoMealGroupsPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("meal_date").string(&self.meal_date);
        w.key("query").string(&self.query);
        json::opt_str(w, "group_code", &self.group_code);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealGroupsPayload {
            rvc: o.int("rvc")?,
            meal_date: o.string("meal_date")?,
            query: o.string("query")?,
            group_code: o.opt_string("group_code")?,
        })
    }
}

/// One group in house (`FoMealGroup`): `Folio.GroupCode`, its `GroupFolio.GroupName` (TCVN3
/// decoded), the entitled folios and the meals they include per meal period.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealGroup {
    /// Group code.
    pub group_code: String,
    /// Group name, decoded from TCVN3.
    pub group_name: String,
    /// Entitled folios in the group.
    pub folios: i32,
    /// Meals the folio is entitled to.
    pub entitled: i32,
}

impl WireJson for FoMealGroup {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("group_code").string(&self.group_code);
        w.key("group_name").string(&self.group_name);
        w.key("folios").int(self.folios.into());
        w.key("entitled").int(self.entitled.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealGroup {
            group_code: o.string("group_code")?,
            group_name: o.string("group_name")?,
            folios: o.int("folios")?,
            entitled: o.int("entitled")?,
        })
    }
}

/// Result of `fo.meal_groups` (`FoMealGroupsResult`): the groups (one with `group_code`), the
/// entitled folios of the group (only with `group_code`), or a `meal_check_reasons` value when
/// the Front Office could not be read (never an error).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealGroupsResult {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// The groups found.
    pub groups: Vec<FoMealGroup>,
    /// The entitled packages, one per folio.
    pub packages: Vec<FoMealPackage>,
    /// Why nothing could be read or answered (`meal_check_reasons`), when so.
    pub reason: Option<String>,
}

impl WireJson for FoMealGroupsResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("groups");
        json::write_items(w, &self.groups);
        w.key("packages");
        json::write_items(w, &self.packages);
        json::opt_str(w, "reason", &self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoMealGroupsResult {
            rvc: o.int("rvc")?,
            groups: o.list("groups", json::item)?,
            packages: o.list("packages", json::item)?,
            reason: o.opt_string("reason")?,
        })
    }
}
