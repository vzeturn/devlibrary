//! Script 260 (RT-1751, ADR 0233 / 0235): the meal verbs read the Front Office `Folio`,
//! `BreakfastCode` and `GroupFolio` and write `dbo.POSMealCheck`; the script runs after 255 and
//! before the temporary 210, grants exactly those and alters no vendor object.

use dl_agent_pda_sync::bootstrap::post_grant_checks::{
    MEAL_CHECK_PERMISSIONS, MEAL_FO_TABLES, meal_check_grants_query,
};
use dl_agent_pda_sync::bootstrap::{STEPS, StepKind, read_script};

/// The code of a script without its `--` comments.
fn code(sql: &str) -> String {
    sql.split('\n')
        .map(|l| l.find("--").map_or(l, |at| &l[..at]))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_meal_grants_run_after_the_ar_grants_and_before_the_full_grant() {
    let ids: Vec<&str> = STEPS.iter().map(|s| s.id).collect();
    let at = ids.iter().position(|i| *i == "meal_grants").unwrap();
    assert_eq!(ids[at - 1], "ar_post_grants");
    // RT-1772: the A/R corrections (280/285) follow, then the narrowing of the full grant.
    assert_eq!(ids[at + 1], "ar_correction_log");
    assert_eq!(ids[at + 3], "narrow_full_rw");
    let step = STEPS[at];
    assert_eq!(
        (step.kind, step.object_name, step.resource_name),
        (StepKind::MealGrants, "pda_sync", "Sql.260_meal_grants.sql")
    );
    assert!(!step.server_level);
    assert_eq!(StepKind::MealGrants.name(), "MealGrants");
}

#[test]
fn the_script_grants_only_the_meal_reads_and_the_meal_check_write() {
    let sql = code(read_script("Sql.260_meal_grants.sql").unwrap());
    for needle in [
        "WHERE ParaName = N'InterfaceDB'",
        "IF @fo IS NULL SET @fo = N'SMILE_FO';",
        "IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()",
        "N'USE ' + QUOTENAME(@fo) + N';",
        "GRANT SELECT ON OBJECT::dbo.Folio TO [pda_sync];",
        "GRANT SELECT ON OBJECT::dbo.BreakfastCode TO [pda_sync];",
        "GRANT SELECT ON OBJECT::dbo.GroupFolio TO [pda_sync];",
        "IF OBJECT_ID(N'dbo.POSMealCheck', N'U') IS NOT NULL",
        "GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.POSMealCheck TO [pda_sync];",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("GRANT ").count(), 4);
    let upper = sql.to_ascii_uppercase();
    for word in [
        "ALTER",
        "DROP",
        "DENY",
        "REVOKE",
        "TRUNCATE",
        "UPDATE",
        "MERGE",
        "CREATE TABLE",
        "DB_OWNER",
        "DB_DATAREADER",
        "DB_DATAWRITER",
        "PASSWORD",
        "GRANT EXECUTE",
        "SMILE_BO",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}

#[test]
fn every_granted_object_is_one_the_meal_sql_names() {
    let reads = format!(
        "{}{}",
        include_str!("../src/commands/sql_meal_check.rs"),
        include_str!("../src/commands/sql_meal_groups.rs")
    );
    for table in MEAL_FO_TABLES {
        assert!(reads.contains(&format!(".dbo.{table}")), "{table}");
    }
    assert!(reads.contains("DELETE FROM dbo.POSMealCheck"));
    assert_eq!(MEAL_FO_TABLES, ["Folio", "BreakfastCode", "GroupFolio"]);
    assert_eq!(MEAL_CHECK_PERMISSIONS, ["SELECT", "INSERT", "DELETE"]);
    assert!(meal_check_grants_query().contains("N'dbo.POSMealCheck'"));
}
