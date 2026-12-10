//! Scripts 240 and 245 (RT-1558 S027, ADR 0217): `txn.fo_post_batch` keeps its post keys in the
//! agent-owned `dbo.Pda_FoPostLog` of the POS database and reads the Front Office `CurrencyDef` and
//! `HotelParameter`; both run after 230 and before the temporary 210, grant nothing else and alter
//! no vendor object.

use dl_agent_pda_sync::bootstrap::{STEPS, StepKind, read_script};

/// The code of a script without its `--` comments.
fn code(sql: &str) -> String {
    sql.split('\n')
        .map(|l| l.find("--").map_or(l, |at| &l[..at]))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_post_log_and_its_grants_run_after_the_po_number_grants_and_before_the_full_grant() {
    // The steps ahead of 240 depend on which verbs are ported, so the position is found by id.
    let at = STEPS
        .iter()
        .position(|s| s.id == "fo_post_log")
        .expect("the fo_post_log step");
    let log = STEPS[at];
    assert_eq!(
        (log.id, log.kind, log.object_name, log.resource_name),
        (
            "fo_post_log",
            StepKind::Table,
            "Pda_FoPostLog",
            "Sql.240_fo_post_log.sql"
        )
    );
    let grants = STEPS[at + 1];
    assert_eq!(
        (
            grants.id,
            grants.kind,
            grants.object_name,
            grants.resource_name
        ),
        (
            "fo_post_grants",
            StepKind::FoPostGrants,
            "pda_sync",
            "Sql.245_fo_post_grants.sql"
        )
    );
    assert!(!log.server_level && !grants.server_level);
    let before = STEPS
        .iter()
        .position(|s| s.id == "po_number_grants")
        .expect("the po_number_grants step");
    assert!(before < at);
    assert_eq!(STEPS[STEPS.len() - 1].id, "narrow_full_rw");
    assert_eq!(StepKind::FoPostGrants.name(), "FoPostGrants");
}

#[test]
fn the_log_script_creates_only_the_agent_table_once_and_grants_select_and_insert() {
    let sql = code(read_script("Sql.240_fo_post_log.sql").unwrap());
    for needle in [
        "IF OBJECT_ID(N'dbo.Pda_FoPostLog', N'U') IS NULL",
        "CREATE TABLE dbo.Pda_FoPostLog (",
        "PostKey     VARCHAR(64)      NOT NULL CONSTRAINT PK_Pda_FoPostLog PRIMARY KEY",
        "Outcome     VARCHAR(12)      NOT NULL",
        "FolioNum    BIGINT           NOT NULL",
        "BalanceCode VARCHAR(10)      NOT NULL",
        "PostedLines INT              NOT NULL",
        "PostedTotal DECIMAL(20,2)    NOT NULL",
        "ReversesKey VARCHAR(64)      NULL",
        "CommandId   UNIQUEIDENTIFIER NULL",
        "GRANT SELECT, INSERT ON OBJECT::dbo.Pda_FoPostLog TO [pda_sync];",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("CREATE TABLE").count(), 1);
    assert_eq!(sql.matches("GRANT ").count(), 1);
    let upper = sql.to_ascii_uppercase();
    for word in [
        "ALTER", "DROP", "UPDATE", "DELETE", "EXEC", "USE ", "SMILE_FO",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}

#[test]
fn the_grant_script_grants_select_on_the_two_front_office_tables_only() {
    let sql = code(read_script("Sql.245_fo_post_grants.sql").unwrap());
    for needle in [
        "WHERE ParaName = N'InterfaceDB'",
        "IF @fo IS NULL SET @fo = N'SMILE_FO';",
        "IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()",
        "N'USE ' + QUOTENAME(@fo) + N';",
        "IF OBJECT_ID(N''dbo.CurrencyDef'', N''U'') IS NOT NULL",
        "GRANT SELECT ON OBJECT::dbo.CurrencyDef TO [pda_sync];",
        "IF OBJECT_ID(N''dbo.HotelParameter'', N''U'') IS NOT NULL",
        "GRANT SELECT ON OBJECT::dbo.HotelParameter TO [pda_sync];",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("GRANT ").count(), 2);
    assert_eq!(sql.matches("GRANT SELECT ON OBJECT::").count(), 2);
    assert_eq!(
        sql.matches("CREATE USER [pda_sync] FOR LOGIN [pda_sync];")
            .count(),
        1
    );
    let upper = sql.to_ascii_uppercase();
    for word in [
        "ALTER",
        "DROP",
        "DENY",
        "REVOKE",
        "TRUNCATE",
        "INSERT",
        "UPDATE",
        "DELETE",
        "MERGE",
        "CREATE TABLE",
        "DB_OWNER",
        "DB_DATAREADER",
        "DB_DATAWRITER",
        "PASSWORD",
        "GRANT EXECUTE",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}
