//! The existence checks of scripts 245, 255 and 260 (RT-1558 S027 / S031; port of the reference
//! agent's `SqlServerAdmin` checks for `txn.fo_post_batch` and `txn.ar_post_invoice`; RT-1751
//! for the meal verbs).
//!
//! Script 245 is done once `pda_sync` can read the Front Office `CurrencyDef` and
//! `HotelParameter` (in the database `Para InterfaceDB` names, else `SMILE_FO`); script 255 is
//! done once `pda_sync` holds every grant it gives in the AR database `GlobPara ARDatabase`
//! names (no default). A database that is missing, is the POS database itself or is not a plain
//! name, and an object a database lacks, have nothing to grant, as in the scripts. Script 260 is
//! done once `pda_sync` can SELECT the Front Office `Folio`/`BreakfastCode`/`GroupFolio` and
//! SELECT/INSERT/DELETE `dbo.POSMealCheck` in the POS database.

use super::admin::{COMMAND_TIMEOUT, run};
use super::error::{Error, Result};
use super::fo_room_charge_check::usable_fo_database;
use crate::util::ctx::Ctx;
use dl_tds::{Client, Param, Results};

/// Whether `@db` names a database other than the POS one (its own statement: SQL Server binds
/// `[db].sys.*` when it compiles a batch, so a guard inside the grant check cannot stop error
/// 208 on a server without that database).
pub const DATABASE_USABLE_SQL: &str =
    "SELECT CASE WHEN DB_ID(@db) IS NULL OR DB_ID(@db) = DB_ID() THEN 0 ELSE 1 END";

/// The tables script 245 grants SELECT on in the Front Office database.
pub const FO_POST_TABLES: [&str; 2] = ["CurrencyDef", "HotelParameter"];

/// The AR database script 255 grants in: `GlobPara ARDatabase`, row 0 first, then the lowest RVC.
pub const AR_DATABASE_SQL: &str = "SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = N'ARDatabase' AND ParaStr IS NOT NULL AND LTRIM(RTRIM(ParaStr)) <> N'' ORDER BY CASE WHEN ISNULL(RVC, 0) = 0 THEN 0 ELSE 1 END, RVC";

/// What script 255 grants in the AR database: (object, kind, permission).
pub const AR_POST_GRANTS: [(&str, &str, &str); 8] = [
    ("CLIENT", "U", "SELECT"),
    ("ARInvoicePayment", "U", "SELECT"),
    ("ARInvoicePayment", "U", "INSERT"),
    ("ARInvoicePayment", "U", "DELETE"),
    ("ARTransactionDetail", "U", "SELECT"),
    ("ARTransactionDetail", "U", "INSERT"),
    ("ARTransactionDetail", "U", "DELETE"),
    ("ARReCalculateBalance", "P", "EXECUTE"),
];

/// What script 285 grants in the AR database for the A/R corrections (RT-1772); the UPDATE on
/// `ARTransactionDetail` is the column grant on `ClientFolioNum` (it shows on the object too).
pub const AR_CORRECTION_GRANTS: [(&str, &str, &str); 7] = [
    ("CLIENT", "U", "SELECT"),
    ("ARApply", "U", "SELECT"),
    ("ARApply", "U", "DELETE"),
    ("ARInvoicePayment", "U", "SELECT"),
    ("ARTransactionDetail", "U", "SELECT"),
    ("ARTransactionDetail", "U", "UPDATE"),
    ("ARReCalculateBalance", "P", "EXECUTE"),
];

/// The tables script 260 grants SELECT on in the Front Office database (the meal reads' joins).
pub const MEAL_FO_TABLES: [&str; 3] = ["Folio", "BreakfastCode", "GroupFolio"];

/// What script 260 grants on `dbo.POSMealCheck` in the POS database.
pub const MEAL_CHECK_PERMISSIONS: [&str; 3] = ["SELECT", "INSERT", "DELETE"];

/// The script 245 check of one table in an existing database `db` (`@name`): 0 while
/// `db.dbo.table` exists without a SELECT grant to `@name`, else 1.
pub fn select_grant_query(db: &str, table: &str) -> String {
    let object = format!("N'[{db}].dbo.{table}', N'U'");
    format!(
        "SELECT CASE WHEN OBJECT_ID({object}) IS NOT NULL AND NOT EXISTS (SELECT 1 FROM [{db}].sys.database_permissions p \
         JOIN [{db}].sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name \
         WHERE p.class = 1 AND p.state = 'G' AND p.permission_name = 'SELECT' AND p.major_id = OBJECT_ID({object})) \
         THEN 0 ELSE 1 END"
    )
}

/// The script 255 check in an existing AR database `db` (`@name`): 0 while an object it grants
/// on exists without its grant to `@name`, else 1.
pub fn ar_post_grants_query(db: &str) -> String {
    ar_grants_query(db, &AR_POST_GRANTS)
}

/// The script 285 check, the same way as [`ar_post_grants_query`].
pub fn ar_correction_grants_query(db: &str) -> String {
    ar_grants_query(db, &AR_CORRECTION_GRANTS)
}

fn ar_grants_query(db: &str, grants: &[(&str, &str, &str)]) -> String {
    let checks: Vec<String> = grants
        .iter()
        .map(|(object, kind, permission)| {
            let id = format!("OBJECT_ID(N'[{db}].dbo.{object}', N'{kind}')");
            format!(
                "({id} IS NULL OR EXISTS (SELECT 1 FROM [{db}].sys.database_permissions p \
                 JOIN [{db}].sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name \
                 WHERE p.class = 1 AND p.state = 'G' AND p.permission_name = '{permission}' AND p.major_id = {id}))"
            )
        })
        .collect();
    format!(
        "SELECT CASE WHEN {} THEN 1 ELSE 0 END",
        checks.join(" AND ")
    )
}

/// The script 260 check of `dbo.POSMealCheck` in the POS database (`@name`): 1 while the table
/// is absent or every permission of [`MEAL_CHECK_PERMISSIONS`] is granted to `@name`.
pub fn meal_check_grants_query() -> String {
    let id = "OBJECT_ID(N'dbo.POSMealCheck', N'U')";
    let held: Vec<String> = MEAL_CHECK_PERMISSIONS
        .iter()
        .map(|permission| {
            format!(
                "EXISTS (SELECT 1 FROM sys.database_permissions p \
                 JOIN sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name \
                 WHERE p.class = 1 AND p.state = 'G' AND p.permission_name = '{permission}' AND p.minor_id = 0 AND p.major_id = {id})"
            )
        })
        .collect();
    format!(
        "SELECT CASE WHEN {id} IS NULL OR ({}) THEN 1 ELSE 0 END",
        held.join(" AND ")
    )
}

/// Script 245: done when the Front Office `CurrencyDef` and `HotelParameter` carry their SELECT
/// grant; an unusable Front Office name or an absent database is skipped (nothing to grant).
pub(super) fn fo_post_grants_exist(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    let Some(fo) = usable_fo_database(c, ctx)? else {
        return Ok(true);
    };
    for table in FO_POST_TABLES {
        let r = run(
            c,
            &select_grant_query(&fo, table),
            &[Param::new("name", name)],
            COMMAND_TIMEOUT,
            ctx,
        )?;
        if scalar_int(&r)? == 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Script 255: done when every object it grants on in the AR database carries its grant; an
/// unset or unusable AR name or an absent database is skipped (nothing to grant).
pub(super) fn ar_post_grants_exist(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    ar_grants_exist(c, name, ar_post_grants_query, ctx)
}

/// Script 285 (RT-1772), checked like script 255.
pub(super) fn ar_correction_grants_exist(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    ar_grants_exist(c, name, ar_correction_grants_query, ctx)
}

fn ar_grants_exist(
    c: &mut Client,
    name: &str,
    query: fn(&str) -> String,
    ctx: &Ctx,
) -> Result<bool> {
    let r = run(c, AR_DATABASE_SQL, &[], COMMAND_TIMEOUT, ctx)?;
    let para = match r.rows().first() {
        Some(row) => row.get::<Option<String>>(0).map_err(cast)?,
        None => None,
    };
    let Some(ar) = para.filter(|d| is_plain_identifier(d)) else {
        return Ok(true);
    };
    let r = run(
        c,
        DATABASE_USABLE_SQL,
        &[Param::new("db", ar.as_str())],
        COMMAND_TIMEOUT,
        ctx,
    )?;
    if scalar_int(&r)? != 1 {
        return Ok(true);
    }
    let r = run(
        c,
        &query(&ar),
        &[Param::new("name", name)],
        COMMAND_TIMEOUT,
        ctx,
    )?;
    Ok(scalar_int(&r)? == 1)
}

/// Script 260: done when the Front Office meal tables (in a usable Front Office database; an
/// unusable name or an absent database is skipped) carry their SELECT grant and the POS
/// database's `POSMealCheck` its SELECT/INSERT/DELETE grants.
pub(super) fn meal_grants_exist(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    if let Some(fo) = usable_fo_database(c, ctx)? {
        for table in MEAL_FO_TABLES {
            let r = run(
                c,
                &select_grant_query(&fo, table),
                &[Param::new("name", name)],
                COMMAND_TIMEOUT,
                ctx,
            )?;
            if scalar_int(&r)? == 0 {
                return Ok(false);
            }
        }
    }
    let r = run(
        c,
        &meal_check_grants_query(),
        &[Param::new("name", name)],
        COMMAND_TIMEOUT,
        ctx,
    )?;
    Ok(scalar_int(&r)? == 1)
}

/// `^[A-Za-z0-9_]+$`: the only database names that are interpolated (bracketed).
fn is_plain_identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn cast(e: impl std::fmt::Display) -> Error {
    Error::unexpected("System.InvalidCastException", e.to_string())
}

/// `Convert.ToInt32(ExecuteScalar())`: no row is 0.
fn scalar_int(r: &Results) -> Result<i64> {
    let n = match r.rows().first() {
        Some(row) => row.get::<Option<i64>>(0).map_err(cast)?,
        None => None,
    };
    Ok(n.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_select_check_passes_for_a_missing_table_and_fails_for_an_ungranted_one() {
        let q = select_grant_query("SMILE_FO", "CurrencyDef");
        assert!(
            q.contains("OBJECT_ID(N'[SMILE_FO].dbo.CurrencyDef', N'U') IS NOT NULL AND NOT EXISTS")
        );
        assert!(q.contains("p.permission_name = 'SELECT'"));
        assert!(q.ends_with("THEN 0 ELSE 1 END"));
        assert_eq!(FO_POST_TABLES, ["CurrencyDef", "HotelParameter"]);
    }

    #[test]
    fn the_ar_check_names_every_grant_of_script_255_and_binds_only_the_login() {
        let q = ar_post_grants_query("AR_DB");
        assert_eq!(
            q.matches("OBJECT_ID(N'[AR_DB]").count() / 2,
            AR_POST_GRANTS.len()
        );
        assert!(q.contains("[AR_DB].dbo.ARReCalculateBalance', N'P'"));
        assert!(q.contains("p.permission_name = 'EXECUTE'"));
        assert!(q.contains("p.permission_name = 'DELETE'"));
        assert!(q.ends_with("THEN 1 ELSE 0 END"));
        assert!(q.contains("u.name = @name") && !q.contains("@db"));
        // The script grants SELECT on CLIENT, then SELECT/INSERT/DELETE on the two AR tables
        // and EXECUTE on the procedure: eight (object, permission) pairs.
        let script = crate::bootstrap::read_script("Sql.255_ar_post_grants.sql").unwrap();
        for (object, _, _) in AR_POST_GRANTS {
            assert!(script.contains(&format!("dbo.{object}")), "{object}");
        }
    }

    #[test]
    fn the_meal_check_names_every_table_and_permission_of_script_260() {
        let q = meal_check_grants_query();
        assert!(
            q.starts_with("SELECT CASE WHEN OBJECT_ID(N'dbo.POSMealCheck', N'U') IS NULL OR (")
        );
        assert!(q.ends_with(") THEN 1 ELSE 0 END"));
        for permission in MEAL_CHECK_PERMISSIONS {
            assert!(q.contains(&format!("p.permission_name = '{permission}'")));
        }
        assert!(!q.contains("UPDATE") && q.contains("u.name = @name"));
        let script = crate::bootstrap::read_script("Sql.260_meal_grants.sql").unwrap();
        for table in MEAL_FO_TABLES {
            assert!(script.contains(&format!("GRANT SELECT ON OBJECT::dbo.{table} TO")));
            assert!(select_grant_query("SMILE_FO", table).contains(&format!("dbo.{table}'")));
        }
        assert!(script.contains("GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.POSMealCheck"));
    }

    #[test]
    fn a_database_name_is_interpolated_only_when_it_is_a_plain_identifier() {
        assert!(is_plain_identifier("SMILE_AR2"));
        assert!(!is_plain_identifier(""));
        assert!(!is_plain_identifier("AR]; DROP"));
        assert!(!is_plain_identifier("AR\n"));
    }
}
