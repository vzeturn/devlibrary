//! The existence check of script 270 (`narrow_full_rw`): done once no database the script
//! narrows (the POS database, `SMILE_FO`, `SMILE_BO`) still gives the login `db_datawriter` or
//! database EXECUTE, and neither SMILE database gives it `db_datareader`. The POS database keeps
//! `db_datareader` (script 050 grants it), and a database the server lacks has nothing to drop.
//! A three-part name of a missing database does not compile, hence the dynamic SQL.

use super::admin::{COMMAND_TIMEOUT, run};
use super::error::{Error, Result};
use crate::util::ctx::Ctx;
use dl_tds::{Client, Param};

/// The script 270 check (`@name`), run in the POS database.
pub fn narrow_full_rw_query() -> String {
    "SET NOCOUNT ON;
DECLARE @done int = 1, @db sysname, @proc nvarchar(300), @reader bit, @pos sysname = DB_NAME();
DECLARE @dbs TABLE (name sysname NOT NULL PRIMARY KEY);
INSERT INTO @dbs (name) SELECT DISTINCT v.name FROM (VALUES (DB_NAME()), (N'SMILE_FO'), (N'SMILE_BO')) v(name)
 WHERE DB_ID(v.name) IS NOT NULL;
WHILE @done = 1 AND EXISTS (SELECT 1 FROM @dbs)
BEGIN
  SELECT TOP (1) @db = name FROM @dbs ORDER BY name;
  SET @proc = QUOTENAME(@db) + N'.sys.sp_executesql';
  SET @reader = CASE WHEN @db = @pos THEN 0 ELSE 1 END;
  EXECUTE @proc N'SELECT @ok = CASE WHEN NOT EXISTS (SELECT 1 FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id AND r.name = N''db_datawriter'' JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = @name)
        AND (@reader = 0 OR NOT EXISTS (SELECT 1 FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id AND r.name = N''db_datareader'' JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = @name))
        AND NOT EXISTS (SELECT 1 FROM sys.database_permissions p
             JOIN sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name
             WHERE p.class = 0 AND p.state = ''G'' AND p.permission_name = ''EXECUTE'')
        THEN 1 ELSE 0 END',
       N'@name sysname, @reader bit, @ok int OUTPUT', @name = @name, @reader = @reader, @ok = @done OUTPUT;
  DELETE FROM @dbs WHERE name = @db;
END
SELECT @done;"
        .to_owned()
}

/// Script 270: done when [`narrow_full_rw_query`] answers 1.
pub(crate) fn narrow_full_rw_done(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    let r = run(
        c,
        &narrow_full_rw_query(),
        &[Param::new("name", name)],
        COMMAND_TIMEOUT,
        ctx,
    )?;
    let n = match r.rows().first() {
        Some(row) => row
            .get::<Option<i64>>(0)
            .map_err(|e| Error::unexpected("System.InvalidCastException", e.to_string()))?,
        None => None,
    };
    Ok(n.unwrap_or(0) == 1)
}
