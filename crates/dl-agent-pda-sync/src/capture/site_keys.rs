//! Site key fallback (RT-2416): a raw-landing table the catalog marks `optional_on_site` whose
//! declared key columns the site's build lacks (SMILE_POS `dbo.RecipeDtl` without `rID`,
//! An Lâm, Awaken) is keyed on the columns the site does have, instead of being read with an
//! `ORDER BY [rID]` that fails with SQL 207 every cycle (RT-2119 only demoted that fault to a
//! skip).

use super::plan::PlanTable;
use super::source::SiteColumn;
use super::util::contains_ignore_case;

/// Key column that numbers the rows sharing one site key (identical lines), so each lands
/// as its own cloud row. Set by [`super::pipeline::capture`] on site-keyed tables.
pub const OCCURRENCE_KEY: &str = "_occurrence";

/// The plan of `p` re-keyed onto `site_columns` (the table's columns on this site, in
/// column order), or `None` when the catalog keys are all there or the table does not
/// qualify (typed or core tables keep failing loudly). The fallback key is every column
/// that is read as a plain value, is not a time stamp and can be compared (no
/// `text`/`ntext`/`image`/`xml`: SQL 306 in an `ORDER BY`), so an edit that only
/// touches `LastChangeTime` keeps the row's key. Such a key need not be unique: the plan
/// tolerates duplicate rows (read whole, never keyset-paged, so a page cannot end inside a
/// run of identical lines) and each row gets an [`OCCURRENCE_KEY`].
pub fn site_keyed(p: &PlanTable, site_columns: &[SiteColumn]) -> Option<PlanTable> {
    if !p.table.pg_raw || !p.table.optional_on_site || site_columns.is_empty() {
        return None;
    }
    let names: Vec<String> = site_columns.iter().map(|c| c.name.clone()).collect();
    let missing = p
        .order_columns
        .iter()
        .chain(p.table.keys())
        .any(|k| !contains_ignore_case(&names, k));
    if !missing {
        return None;
    }
    let times = p.table.datetime_columns.clone().unwrap_or_default();
    let keys: Vec<String> = site_columns
        .iter()
        .filter(|c| {
            c.is_comparable()
                && !contains_ignore_case(&p.exclude, &c.name)
                && !contains_ignore_case(&p.bytes, &c.name)
                && !contains_ignore_case(&times, &c.name)
        })
        .map(|c| c.name.clone())
        .collect();
    if keys.is_empty() {
        return None;
    }
    let mut keyed = p.clone();
    keyed.order_columns = keys.clone();
    keyed.table.monotonic_key = None;
    keyed.table.duplicate_rows_tolerated = true;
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

    fn typed(names: &[String]) -> Vec<SiteColumn> {
        names
            .iter()
            .map(|n| SiteColumn::new(n, "varchar"))
            .collect()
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

        let keyed = site_keyed(&p, &typed(&site)).expect("rID missing: re-keyed");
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
        assert!(
            site_keyed(&p, &typed(&site)).is_none(),
            "case-insensitive match"
        );
    }

    #[test]
    fn a_core_table_is_never_re_keyed() {
        let p = plan_of("DefRVCList");
        assert!(site_keyed(&p, &typed(&["Whatever".to_owned()])).is_none());
    }

    #[test]
    fn uncomparable_columns_stay_out_of_the_key_and_the_order_by() {
        let p = plan_of("RecipeDtl");
        let site = vec![
            SiteColumn::new("RecipeCode", "varchar"),
            SiteColumn::new("ICode", "nvarchar"),
            SiteColumn::new("Memo", "text"),
            SiteColumn::new("Note", "NTEXT"),
            SiteColumn::new("Pic", "image"),
            SiteColumn::new("Spec", "xml"),
            SiteColumn::new("IQty", "decimal"),
        ];
        let keyed = site_keyed(&p, &site).expect("rID missing: re-keyed");
        assert_eq!(keyed.order_columns, s(&["RecipeCode", "ICode", "IQty"]));
        let names: Vec<String> = site.iter().map(|c| c.name.clone()).collect();
        let text = sql(&keyed, &names);
        let order_by = &text[text.find("ORDER BY").expect(&text)..];
        for c in ["Memo", "Note", "Pic", "Spec"] {
            assert!(!order_by.contains(c), "{c} in {order_by}");
        }
    }

    #[test]
    fn a_site_keyed_plan_is_read_whole() {
        let keyed = site_keyed(&plan_of("RecipeDtl"), &typed(&s(&["RecipeCode", "ICode"])))
            .expect("re-keyed");
        assert!(keyed.table.duplicate_rows_tolerated);
    }

    mod engine {
        use super::super::OCCURRENCE_KEY;
        use crate::capture::test_support::{Harness, bg, row};
        use crate::contracts::mapping::RawValue;

        fn line(code: Option<&str>, item: &str) -> crate::capture::source::VendorRow {
            row(&[
                (
                    "RecipeCode",
                    code.map_or(RawValue::Null, |c| RawValue::String(c.into())),
                ),
                ("ICode", RawValue::String(item.into())),
                ("IQty", RawValue::I32(1)),
            ])
        }

        fn site(rows: Vec<crate::capture::source::VendorRow>) -> Harness {
            let mut h = Harness::new();
            h.options.page_rows = 2;
            h.source
                .schema("RecipeDtl", &["RecipeCode", "ICode", "IQty"])
                .add("RecipeDtl", rows);
            h
        }

        #[test]
        fn identical_lines_across_a_page_boundary_are_all_captured_apart() {
            // Three identical lines then one more, two rows a page: a keyset page would end
            // inside the run and skip the third; one wire key would merge them in the cloud.
            let a = || line(Some("R1"), "I1");
            let h = site(vec![a(), a(), a(), line(Some("R1"), "I2")]);
            let e = h.engine();
            let first = e.run_masters(&bg()).unwrap();
            assert!(first.rejected.is_empty(), "{:?}", first.rejected);
            let rows = h.sink.rows("RecipeDtl");
            assert_eq!(rows.len(), 4);
            let mut keys: Vec<String> = rows.iter().map(|r| format!("{:?}", r.key)).collect();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), 4, "every line has its own wire key");
            let mut occ: Vec<String> = rows
                .iter()
                .filter_map(|r| r.key.get(OCCURRENCE_KEY).cloned().flatten())
                .collect();
            occ.sort();
            assert_eq!(occ, ["0", "0", "1", "2"]);

            h.sink.clear();
            let second = e.run_masters(&bg()).unwrap();
            assert_eq!(second.batches, 0, "occurrence keys are stable");
        }

        #[test]
        fn null_in_the_first_site_key_column_is_kept() {
            let h = site(vec![line(None, "I1"), line(Some("R1"), "I1")]);
            let report = h.engine().run_masters(&bg()).unwrap();
            assert!(report.rejected.is_empty(), "{:?}", report.rejected);
            assert_eq!(h.sink.rows("RecipeDtl").len(), 2);
        }
    }
}
