//! Scripts 250 and 255 (RT-1558 S031): `txn.ar_post_invoice` keeps its post keys in the
//! agent-owned `dbo.Pda_ArPostLog` of the POS database and writes the A/R invoice in the AR
//! database (`GlobPara ARDatabase`); both run after 245 and before the temporary 210, grant only
//! what the write uses and alter no vendor object.

use dl_agent_pda_sync::bootstrap::{STEPS, StepKind, read_script};

/// The code of a script without its `--` comments.
fn code(sql: &str) -> String {
    sql.split('\n')
        .map(|l| l.find("--").map_or(l, |at| &l[..at]))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_ar_log_and_its_grants_run_after_the_fo_post_grants_and_before_the_full_grant() {
    let at = STEPS
        .iter()
        .position(|s| s.id == "fo_post_grants")
        .expect("the fo_post_grants step");
    let ids: Vec<_> = STEPS[at..]
        .iter()
        .map(|s| (s.id, s.kind, s.object_name, s.resource_name, s.server_level))
        .collect();
    assert_eq!(
        ids,
        vec![
            (
                "fo_post_grants",
                StepKind::FoPostGrants,
                "pda_sync",
                "Sql.245_fo_post_grants.sql",
                false
            ),
            (
                "ar_post_log",
                StepKind::Table,
                "Pda_ArPostLog",
                "Sql.250_ar_post_log.sql",
                false
            ),
            (
                "ar_post_grants",
                StepKind::ArPostGrants,
                "pda_sync",
                "Sql.255_ar_post_grants.sql",
                false
            ),
            (
                "meal_grants",
                StepKind::MealGrants,
                "pda_sync",
                "Sql.260_meal_grants.sql",
                false
            ),
            (
                "ar_correction_log",
                StepKind::Table,
                "Pda_ArCorrectionLog",
                "Sql.280_ar_correction_log.sql",
                false
            ),
            (
                "ar_correction_grants",
                StepKind::ArCorrectionGrants,
                "pda_sync",
                "Sql.285_ar_correction_grants.sql",
                false
            ),
            (
                "narrow_full_rw",
                StepKind::NarrowFullRw,
                "pda_sync",
                "Sql.270_narrow_full_rw.sql",
                false
            ),
        ]
    );
    assert_eq!(StepKind::ArPostGrants.name(), "ArPostGrants");
}

#[test]
fn the_log_script_creates_only_the_agent_table_once_and_grants_select_and_insert() {
    let sql = code(read_script("Sql.250_ar_post_log.sql").unwrap());
    assert!(sql.contains("IF OBJECT_ID(N'dbo.Pda_ArPostLog', N'U') IS NULL"));
    assert!(sql.contains("CONSTRAINT PK_Pda_ArPostLog PRIMARY KEY"));
    assert!(sql.contains("GRANT SELECT, INSERT ON OBJECT::dbo.Pda_ArPostLog TO [pda_sync];"));
    assert_eq!(sql.matches("CREATE TABLE").count(), 1);
    assert_eq!(sql.matches("GRANT ").count(), 1);
    let upper = sql.to_ascii_uppercase();
    for word in [
        "ALTER",
        "DROP",
        "UPDATE",
        "DELETE",
        "DB_OWNER",
        "GRANT EXECUTE",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}

#[test]
fn the_grant_script_grants_only_the_ar_invoice_write_in_the_ar_database() {
    let sql = code(read_script("Sql.255_ar_post_grants.sql").unwrap());
    for needle in [
        "WHERE ParaName = N'ARDatabase'",
        "IF @ar IS NOT NULL AND @ar NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@ar) IS NOT NULL AND DB_ID(@ar) <> DB_ID()",
        "N'USE ' + QUOTENAME(@ar) + N';",
        "GRANT SELECT ON OBJECT::dbo.CLIENT TO [pda_sync];",
        "GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.ARInvoicePayment TO [pda_sync];",
        "GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.ARTransactionDetail TO [pda_sync];",
        "GRANT EXECUTE ON OBJECT::dbo.ARReCalculateBalance TO [pda_sync];",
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
        "DB_DATAWRITER",
        "PASSWORD",
        "SMILE_BO",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}
