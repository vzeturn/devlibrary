//! Scripts 280 and 285 (RT-1772, ADR 0239): the A/R corrections keep their keys in the
//! agent-owned `dbo.Pda_ArCorrectionLog` of the POS database and correct A/R in the AR database
//! (`GlobPara ARDatabase`); both run after 255 and 260 and before the temporary 210, grant only what the
//! corrections use (the account column of `ARTransactionDetail`, no INSERT anywhere) and alter
//! no vendor object.

use dl_agent_pda_sync::bootstrap::post_grant_checks::{
    AR_CORRECTION_GRANTS, ar_correction_grants_query,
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
fn the_correction_log_and_its_grants_run_after_the_meal_grants_and_before_the_full_grant() {
    let ids: Vec<_> = STEPS[STEPS.len() - 4..]
        .iter()
        .map(|s| (s.id, s.kind, s.object_name, s.resource_name, s.server_level))
        .collect();
    assert_eq!(
        ids,
        vec![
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
    assert_eq!(StepKind::ArCorrectionGrants.name(), "ArCorrectionGrants");
}

#[test]
fn the_log_script_creates_only_the_agent_table_once_and_grants_select_and_insert() {
    let sql = code(read_script("Sql.280_ar_correction_log.sql").unwrap());
    assert!(sql.contains("IF OBJECT_ID(N'dbo.Pda_ArCorrectionLog', N'U') IS NULL"));
    assert!(sql.contains("CONSTRAINT PK_Pda_ArCorrectionLog PRIMARY KEY"));
    assert!(sql.contains("GRANT SELECT, INSERT ON OBJECT::dbo.Pda_ArCorrectionLog TO [pda_sync];"));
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
fn the_grant_script_grants_only_the_correction_writes_in_the_ar_database() {
    let sql = code(read_script("Sql.285_ar_correction_grants.sql").unwrap());
    for needle in [
        "WHERE ParaName = N'ARDatabase'",
        "IF @ar IS NOT NULL AND @ar NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@ar) IS NOT NULL AND DB_ID(@ar) <> DB_ID()",
        "N'USE ' + QUOTENAME(@ar) + N';",
        "GRANT SELECT ON OBJECT::dbo.CLIENT TO [pda_sync];",
        "GRANT SELECT, DELETE ON OBJECT::dbo.ARApply TO [pda_sync];",
        "GRANT SELECT ON OBJECT::dbo.ARInvoicePayment TO [pda_sync];",
        "GRANT SELECT ON OBJECT::dbo.ARTransactionDetail TO [pda_sync];",
        "GRANT UPDATE (ClientFolioNum) ON OBJECT::dbo.ARTransactionDetail TO [pda_sync];",
        "GRANT EXECUTE ON OBJECT::dbo.ARReCalculateBalance TO [pda_sync];",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("GRANT ").count(), 6);
    let upper = sql.to_ascii_uppercase();
    for word in [
        "ALTER",
        "DROP",
        "DENY",
        "REVOKE",
        "TRUNCATE",
        "INSERT",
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

#[test]
fn the_grant_check_covers_every_grant_of_script_275() {
    assert_eq!(AR_CORRECTION_GRANTS.len(), 7);
    let q = ar_correction_grants_query("SMILE_AR");
    for (object, kind, permission) in AR_CORRECTION_GRANTS {
        assert!(
            q.contains(&format!("OBJECT_ID(N'[SMILE_AR].dbo.{object}', N'{kind}')")),
            "{object}"
        );
        assert!(
            q.contains(&format!("p.permission_name = '{permission}'")),
            "{permission}"
        );
    }
    assert!(q.starts_with("SELECT CASE WHEN "));
}
