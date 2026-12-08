//! Site key fallback (RT-2416): a raw-landing table the catalog marks `optional_on_site` whose
//! declared key columns the site's build lacks (SMILE_POS `dbo.RecipeDtl` without `rID`,
//! An Lâm, Awaken) is keyed on the columns the site does have, instead of being read with an
//! `ORDER BY [rID]` that fails with SQL 207 every cycle (RT-2119 only demoted that fault to a
//! skip).

use super::plan::PlanTable;
use super::util::contains_ignore_case;

/// The plan of `p` re-keyed onto `site_columns` (the table's columns on this site, in
/// column order), or `None` when the catalog keys are all there or the table does not
/// qualify (typed or core tables keep failing loudly). The fallback key is every column
/// that is read as a plain value and is not a time stamp, so an edit that only touches
/// `LastChangeTime` keeps the row's key.
pub fn site_keyed(p: &PlanTable, site_columns: &[String]) -> Option<PlanTable> {
    if !p.table.pg_raw || !p.table.optional_on_site || site_columns.is_empty() {
        return None;
    }
    let missing = p
        .order_columns
        .iter()
        .chain(p.table.keys())
        .any(|k| !contains_ignore_case(site_columns, k));
    if !missing {
        return None;
    }
    let times = p.table.datetime_columns.clone().unwrap_or_default();
    let keys: Vec<String> = site_columns
        .iter()
        .filter(|c| {
            !contains_ignore_case(&p.exclude, c)
                && !contains_ignore_case(&p.bytes, c)
                && !contains_ignore_case(&times, c)
        })
        .cloned()
        .collect();
    if keys.is_empty() {
        return None;
    }
    let mut keyed = p.clone();
    keyed.order_columns = keys.clone();
    keyed.table.monotonic_key = None;
    keyed.site_keys = Some(keys);
    Some(keyed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::context::CaptureContext;
    use crate::capture::options::CaptureOptions;
    use crate::capture::plan::CapturePlan;
    use crate::capture::sql_builder;
    use crate::contracts::catalog::SyncCatalog;
    use crate::contracts::time::TimeZone;
    use std::sync::Arc;

    fn plan_of(table: &str) -> PlanTable {
        let catalog = SyncCatalog::load().unwrap();
        let opts = CaptureOptions::new(
            "agent-1",
            Arc::new(TimeZone::fixed("SE Asia Standard Time", 420)),
        );
        CapturePlan::build(catalog, &opts)
            .unwrap()
            .find(table)
            .cloned()
            .unwrap()
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    fn sql(p: &PlanTable, columns: &[String]) -> String {
        sql_builder::build(&CaptureContext::query(p), columns, &[], true)
            .unwrap()
            .sql
    }

    #[test]
    fn recipe_dtl_without_rid_no_longer_orders_by_rid() {
        let p = plan_of("RecipeDtl");
        let site = s(&[
            "RecipeCode",
            "ICode",
            "IQty",
            "StkUnitIdx",
            "LastChangeTime",
        ]);
        assert!(
            sql(&p, &site).contains("[rID]"),
            "the catalog plan reads rID"
        );

        let keyed = site_keyed(&p, &site).expect("rID missing: re-keyed");
        let text = sql(&keyed, &site);
        assert!(!text.to_lowercase().contains("rid"), "{text}");
        assert_eq!(
            keyed.order_columns,
            s(&["RecipeCode", "ICode", "IQty", "StkUnitIdx"])
        );
        assert_eq!(
            keyed.site_keys.as_deref(),
            Some(keyed.order_columns.as_slice())
        );
    }

    #[test]
    fn recipe_dtl_with_rid_keeps_the_catalog_key() {
        let p = plan_of("RecipeDtl");
        let site = s(&["RID", "RecipeCode", "ICode", "IQty"]);
        assert!(site_keyed(&p, &site).is_none(), "case-insensitive match");
    }

    #[test]
    fn a_core_table_is_never_re_keyed() {
        let p = plan_of("DefRVCList");
        assert!(site_keyed(&p, &s(&["Whatever"])).is_none());
    }
}
