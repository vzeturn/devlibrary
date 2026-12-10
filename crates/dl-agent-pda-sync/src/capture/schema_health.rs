//! Which skipped tables mark the module `SQL_SCHEMA_MISMATCH` (RT-2008 follow-up): a table the
//! catalog marks `optional_on_site` that fails on a schema error is skipped and logged, and the
//! module stays healthy; the core tables keep capturing either way.

use crate::contracts::catalog::SyncCatalog;

/// Whether a schema failure of `table` degrades the whole module.
pub fn degrades_module(catalog: &SyncCatalog, table: &str) -> bool {
    !catalog.find(table).is_some_and(|t| t.optional_on_site)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_fault_of_the_recipe_mirror_does_not_degrade_the_module() {
        let c = SyncCatalog::load().unwrap();
        assert!(
            !degrades_module(c, "RecipeDtl"),
            "RT-2008 mirror is optional on a site"
        );
        assert!(!degrades_module(c, "recipedtl"), "case-insensitive");
    }

    #[test]
    fn a_core_table_schema_fault_still_degrades_the_module() {
        let c = SyncCatalog::load().unwrap();
        assert!(degrades_module(c, "Invoice"));
        assert!(degrades_module(c, "RVCItem"));
        assert!(degrades_module(c, "NotInTheCatalog"));
    }
}
