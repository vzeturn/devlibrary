//! The existence check of script 230 (`230_fo_picture_grants.sql`, RT-1558 S032, ADR 0207):
//! `fo.guest_picture` reads `AdditionalName` in the Front Office database and
//! `ProfilePicture` in [`PICTURE_DATABASE`]. The script is done once `pda_sync` holds SELECT
//! on each of those tables in a database that exists and is not the POS database; a database
//! or a table that is not there has nothing to grant.

use super::admin::{COMMAND_TIMEOUT, run};
use super::error::{Error, Result};
use super::fo_room_charge_check::usable_fo_database;
use super::models::BootstrapStep;
use crate::util::ctx::Ctx;
use dl_tds::{Client, Param, Results};

/// The picture database script 230 grants on: the agent's default `PictureDatabase`.
pub const PICTURE_DATABASE: &str = "SMILE_Picture";

/// 1 when database `@db` is missing or the POS database itself (nothing to check there). Run
/// on its own first: a query naming `[db].sys.*` of a missing database fails to compile.
pub const DATABASE_ABSENT_SQL: &str =
    "SELECT CASE WHEN DB_ID(@db) IS NULL OR DB_ID(@db) = DB_ID() THEN 1 ELSE 0 END";

/// The script 230 check of one table in an existing database `db` (`@name`): 0 while
/// `db.dbo.table` exists without a SELECT grant to `@name`, else 1. `db` and `table` are
/// plain identifiers chosen by the caller.
pub fn select_grant_query(db: &str, table: &str) -> String {
    let object = format!("N'[{db}].dbo.{table}', N'U'");
    format!(
        "SELECT CASE WHEN OBJECT_ID({object}) IS NOT NULL AND NOT EXISTS (SELECT 1 FROM [{db}].sys.database_permissions p \
         JOIN [{db}].sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name \
         WHERE p.class = 1 AND p.state = 'G' AND p.permission_name = 'SELECT' AND p.major_id = OBJECT_ID({object})) \
         THEN 0 ELSE 1 END"
    )
}

/// `Convert.ToInt32(ExecuteScalar())`: no row is 0; a result that cannot be read as an integer
/// is a cast error, never an answer.
fn answer(r: &Results) -> Result<i64> {
    let n = match r.rows().first() {
        Some(row) => row
            .get::<Option<i64>>(0)
            .map_err(|e| Error::unexpected("System.InvalidCastException", e.to_string()))?,
        None => None,
    };
    Ok(n.unwrap_or(0))
}

/// 230: done when every table the script grants, in a database that exists and is not the
/// POS database, carries its SELECT grant; an unusable Front Office name is skipped.
pub(super) fn fo_picture_grants_exist(
    c: &mut Client,
    step: &BootstrapStep,
    ctx: &Ctx,
) -> Result<bool> {
    let mut targets = Vec::with_capacity(2);
    if let Some(fo) = usable_fo_database(c, ctx)? {
        targets.push((fo, "AdditionalName"));
    }
    targets.push((PICTURE_DATABASE.to_owned(), "ProfilePicture"));
    for (db, table) in targets {
        let r = run(
            c,
            DATABASE_ABSENT_SQL,
            &[Param::new("db", db.as_str())],
            COMMAND_TIMEOUT,
            ctx,
        )?;
        if answer(&r)? == 1 {
            continue;
        }
        let r = run(
            c,
            &select_grant_query(&db, table),
            &[Param::new("name", step.object_name)],
            COMMAND_TIMEOUT,
            ctx,
        )?;
        if answer(&r)? == 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
