//! Script 230 (RT-1558 S032, ADR 0207): `fo.guest_picture` needs SELECT on the Front Office
//! `AdditionalName` and `SMILE_Picture.dbo.ProfilePicture`; it runs after 200 and before the
//! temporary 210, grants nothing else and alters no vendor object; the existence check reads only
//! those two grants.

use dl_agent_pda_sync::bootstrap::fo_picture_check::{
    DATABASE_ABSENT_SQL, PICTURE_DATABASE, select_grant_query,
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
fn the_picture_script_runs_before_the_temporary_full_grant() {
    let at = STEPS
        .iter()
        .position(|s| s.id == "fo_picture_grants")
        .expect("the step is registered");
    let step = STEPS[at];
    assert_eq!(
        (step.id, step.kind, step.object_name, step.resource_name),
        (
            "fo_picture_grants",
            StepKind::FoPictureGrants,
            "pda_sync",
            "Sql.230_fo_picture_grants.sql"
        )
    );
    assert!(!step.server_level);
    let ids: Vec<&str> = STEPS.iter().map(|s| s.id).collect();
    assert!(ids.iter().position(|i| *i == "po_number_grants").unwrap() < at);
    assert_eq!(ids[ids.len() - 1], "full_rw_grants");
    assert!(at < ids.len() - 1);
    assert_eq!(StepKind::FoPictureGrants.name(), "FoPictureGrants");
}

#[test]
fn the_picture_script_grants_select_on_the_guest_and_avatar_tables_only() {
    let sql = code(read_script("Sql.230_fo_picture_grants.sql").unwrap());
    for needle in [
        "WHERE ParaName = N'InterfaceDB'",
        "IF @fo IS NULL SET @fo = N'SMILE_FO';",
        "IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()",
        "N'USE ' + QUOTENAME(@fo) + N';",
        "GRANT SELECT ON OBJECT::dbo.AdditionalName TO [pda_sync];",
        "IF DB_ID(N'SMILE_Picture') IS NOT NULL AND DB_ID(N'SMILE_Picture') <> DB_ID()",
        "N'USE [SMILE_Picture];",
        "GRANT SELECT ON OBJECT::dbo.ProfilePicture TO [pda_sync];",
        "IF OBJECT_ID(N''dbo.ProfilePicture'', N''U'') IS NOT NULL",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("GRANT ").count(), 2);
    assert_eq!(sql.matches("GRANT SELECT ON OBJECT::").count(), 2);
    assert_eq!(
        sql.matches("CREATE USER [pda_sync] FOR LOGIN [pda_sync];")
            .count(),
        2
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
        "DB_OWNER",
        "DB_DATAREADER",
        "DB_DATAWRITER",
        "PASSWORD",
        "GRANT EXECUTE",
    ] {
        assert!(!upper.contains(word), "{word}");
    }
}

#[test]
fn the_check_asks_for_the_database_first_then_the_select_grant_of_its_table() {
    assert_eq!(PICTURE_DATABASE, "SMILE_Picture");
    assert!(DATABASE_ABSENT_SQL.contains("DB_ID(@db) IS NULL OR DB_ID(@db) = DB_ID() THEN 1"));
    let q = select_grant_query("SMILE_Picture", "ProfilePicture");
    for needle in [
        "OBJECT_ID(N'[SMILE_Picture].dbo.ProfilePicture', N'U') IS NOT NULL",
        "FROM [SMILE_Picture].sys.database_permissions p",
        "JOIN [SMILE_Picture].sys.database_principals u",
        "u.name = @name",
        "p.permission_name = 'SELECT'",
        "THEN 0 ELSE 1 END",
    ] {
        assert!(q.contains(needle), "{needle}");
    }
    assert!(
        !q.contains("@db"),
        "the database is checked by its own query first"
    );
}
