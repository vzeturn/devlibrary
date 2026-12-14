//! Read-only checks as `pda_sync` (port of `Bootstrap/AgentLoginProbe.cs` and
//! `Bootstrap/OrderGrantsProbe.cs`).

use super::admin::run;
use super::error::{Error, Result, tds_failure};
use super::models::SqlInstance;
use crate::config::sql::agent_connection;
use crate::config::{AgentError, codes};
use crate::reporting::sql_error::SqlFailure;
use crate::util::ctx::Ctx;
use dl_tds::{Client, Param};
use std::time::Duration;

/// `CommandTimeout` of the probe reads.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Proves the runtime login works before the one-time code is spent (`IAgentLoginProbe`).
pub trait AgentLoginProbe: Send + Sync {
    /// Signs in as `pda_sync` and reads; fails with `SQL_LOGIN_VERIFY_FAILED`.
    fn verify(
        &self,
        instance: &SqlInstance,
        database: &str,
        password: &str,
        ctx: &Ctx,
    ) -> Result<()>;
}

/// The open-check header, the first table capture reads.
pub const CAPTURED_TABLE: &str = "dbo.TmpInvoice";
/// The agent's own tables.
pub const AGENT_TABLES: [&str; 2] = ["dbo.Pda_SyncCommandLog", "dbo.Pda_SyncState"];

/// `SqlAgentLoginProbe.Describe`: the hint for a SQL error of the login check.
pub fn describe_login_failure(number: i32, database: &str, table: Option<&str>) -> String {
    let t = table.unwrap_or("");
    match number {
        18456 => "SQL Server rejected the pda_sync login (error 18456). Check that SQL logins are allowed (mixed mode, service restarted) \
                  and that the login is enabled, then run enroll again."
            .to_owned(),
        4060 => format!(
            "pda_sync signed in but cannot open database {database} (error 4060). Run enroll again as a SQL Server administrator."
        ),
        229 | 230 => format!(
            "pda_sync may not read {t} in {database} (error {number}). Run enroll again as a SQL Server administrator to re-apply the grants."
        ),
        208 => format!("{t} does not exist in {database} or is not visible to pda_sync (error 208)."),
        _ if table.is_none() => {
            format!("pda_sync could not connect to database {database} (error {number}).")
        }
        _ => format!("pda_sync could not read {t} in {database} (error {number})."),
    }
}

/// `SqlAgentLoginProbe.Fail`.
pub fn login_failure(number: i32, database: &str, table: Option<&str>) -> AgentError {
    AgentError::new(
        codes::SQL_LOGIN_VERIFY_FAILED,
        describe_login_failure(number, database, table) + " The enrollment code was not used.",
    )
}

/// The real probe: `SELECT TOP (1) 1 FROM dbo.TmpInvoice` and both agent tables
/// (`SqlAgentLoginProbe`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlAgentLoginProbe;

/// Opens `cfg`; a failure is cancellation or an escaped `SqlException`.
pub(crate) fn connect(cfg: &dl_tds::Config, ctx: &Ctx) -> std::result::Result<Client, Error> {
    if ctx.is_done() {
        return Err(Error::cancelled());
    }
    match crate::config::sql::connect(cfg) {
        Ok(mut c) => {
            c.take_messages();
            Ok(c)
        }
        Err(_) if ctx.is_done() => Err(Error::cancelled()),
        Err(e) => Err(match tds_failure(&e, &[]) {
            Ok(f) => Error::sql_exception(&f),
            Err(ex) => Error::Unexpected(ex),
        }),
    }
}

fn as_login_failure(e: Error, database: &str, table: Option<&str>) -> Error {
    match e.sql() {
        Some(f) => Error::Agent(login_failure(f.number(), database, table)),
        None => e,
    }
}

impl AgentLoginProbe for SqlAgentLoginProbe {
    fn verify(
        &self,
        instance: &SqlInstance,
        database: &str,
        password: &str,
        ctx: &Ctx,
    ) -> Result<()> {
        let cfg = agent_connection(&instance.server_name, database, password);
        let mut c = connect(&cfg, ctx).map_err(|e| as_login_failure(e, database, None))?;
        let read = |c: &mut Client, sql: &str, table: &str| {
            run(c, sql, &[], PROBE_TIMEOUT, ctx)
                .map(|_| ())
                .map_err(|e| as_login_failure(e, database, Some(table)))
        };
        read(
            &mut c,
            &format!("SELECT TOP (1) 1 FROM {CAPTURED_TABLE}"),
            CAPTURED_TABLE,
        )?;
        for table in AGENT_TABLES {
            read(
                &mut c,
                &format!("SELECT COUNT(*) FROM {table} WHERE 1 = 0"),
                table,
            )?;
        }
        Ok(())
    }
}

/// Whether the order-verb grants are in place, read as `pda_sync` (`IOrderGrantsProbe`,
/// GR1).
pub trait OrderGrantsProbe: Send + Sync {
    /// The missing permissions (`EXECUTE dbo.PostITrn`); empty when in place. A SQL
    /// failure is an escaped `SqlException` ([`Error::sql`]).
    fn missing(
        &self,
        instance: &str,
        database: &str,
        password: &str,
        ctx: &Ctx,
    ) -> Result<Vec<String>>;
}

/// The permissions that stand for the order scripts (`SqlOrderGrantsProbe.Checked`):
/// object, permission, column; with the shift and cash-log writes of script 150 (RT-1427).
/// `PONumber` is script 200 (RT-1413, RT-1425); a column the build lacks is probed as NULL
/// ([`MONEY_COLUMN_PROBE_SQL`]) and not reported.
pub const CHECKED: [(&str, &str, Option<&str>); 9] = [
    ("dbo.PostITrn", "EXECUTE", None),
    ("dbo.tmpInvoice", "INSERT", None),
    ("dbo.tmpInvoice", "UPDATE", Some("NGuest")),
    ("dbo.tmpTrn", "UPDATE", Some("CheckNo")),
    ("dbo.CashierShift", "INSERT", None),
    ("dbo.CashierShift", "UPDATE", Some("CashEnd")),
    ("dbo.ShiftMoney", "DELETE", None),
    ("dbo.DailyCashLog", "INSERT", None),
    ("dbo.tmpInvoice", "UPDATE", Some("PONumber")),
];

/// The wide grant left over from RT-1425 (script 210, gone), read as `pda_sync` in the POS
/// database as `1 - flag`: `0` is a writer-role membership or the database-wide EXECUTE still
/// held. It makes the service self-repair apply script 270 (RT-1429), which removes both.
pub const FULL_RW_SQL: &str = "SELECT 1 - IS_MEMBER(N'db_datawriter'), \
     1 - HAS_PERMS_BY_NAME(NULL, N'DATABASE', N'EXECUTE');";

/// The still-wide entries of [`FULL_RW_SQL`]'s row: `0` is still held (to revoke), `NULL`
/// (unknown) is not reported.
pub fn full_rw_missing(
    writer: Option<&dl_tds::Value>,
    execute: Option<&dl_tds::Value>,
) -> Vec<String> {
    let mut out = Vec::new();
    if writer == Some(&dl_tds::Value::I32(0)) {
        out.push("REVOKE ROLE db_datawriter".to_owned());
    }
    if execute == Some(&dl_tds::Value::I32(0)) {
        out.push("REVOKE EXECUTE DATABASE".to_owned());
    }
    out
}

/// The per-RVC counters of `100_sequence_grants.sql` (RT-0654) that `pda_sync` may not
/// update, as `dbo.LastCheck4` (`SqlOrderGrantsProbe.CounterGrantsSql`). The candidates are
/// every RVC of `dbo.Para` under both prefixes plus the counters `pda_sync` can already see:
/// a sequence it holds no permission on is not in its `sys.objects`. A name with no object
/// behind it gives NULL and is not reported.
pub const COUNTER_GRANTS_SQL: &str = "SELECT (CASE x.type WHEN 'U' THEN N'INSERT ' ELSE N'UPDATE ' END) + c.name FROM (
    SELECT N'dbo.' + k.prefix + r.rvc AS name
    FROM (SELECT DISTINCT LTRIM(RTRIM(CAST(RVC AS nvarchar(20)))) AS rvc FROM dbo.Para WHERE RVC IS NOT NULL) r
    CROSS JOIN (VALUES (N'LastCheck'), (N'LastTrn')) k(prefix)
    WHERE r.rvc <> N'' AND r.rvc NOT LIKE N'%[^0-9]%'
    UNION
    SELECT N'dbo.' + o.name FROM sys.objects o
    WHERE o.schema_id = SCHEMA_ID(N'dbo') AND o.type IN ('SO', 'U')
      AND ((o.name LIKE N'LastCheck[0-9]%' AND SUBSTRING(o.name, 10, 128) NOT LIKE N'%[^0-9]%')
        OR (o.name LIKE N'LastTrn[0-9]%' AND SUBSTRING(o.name, 8, 128) NOT LIKE N'%[^0-9]%'))
) c
JOIN sys.objects x ON x.object_id = OBJECT_ID(c.name) AND x.type IN ('SO', 'U')
WHERE HAS_PERMS_BY_NAME(c.name, N'OBJECT', CASE x.type WHEN 'U' THEN N'INSERT' ELSE N'UPDATE' END) = 0
ORDER BY c.name;";

/// The missing-permission entries of [`COUNTER_GRANTS_SQL`]'s rows (`UPDATE dbo.LastCheck4`).
pub fn counter_grants_missing(rows: &[dl_tds::Value]) -> Vec<String> {
    rows.iter()
        .filter_map(|v| match v {
            dl_tds::Value::String(name) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// One column grant of [`super::admin::MONEY_GRANTS`]: NULL (not reported) when the table is
/// visible but has no such column, else `HAS_PERMS_BY_NAME` on the column.
pub const MONEY_COLUMN_PROBE_SQL: &str = "SELECT CASE WHEN OBJECT_ID(@obj, N'U') IS NOT NULL AND COL_LENGTH(@obj, @column) IS NULL THEN NULL ELSE HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission, @column, N'COLUMN') END;";

/// A column grant of [`super::admin::MONEY_GRANTS`]: NULL (not reported) unless the user table
/// and the column both exist, as script 180 grants only then. `HAS_PERMS_BY_NAME` alone reads 0
/// on a table the build lacks, which would report missing grants no script can give.
pub const MONEY_GRANT_COLUMN_PROBE_SQL: &str = "SELECT CASE WHEN OBJECT_ID(@obj, N'U') IS NULL OR COL_LENGTH(@obj, @column) IS NULL THEN NULL ELSE HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission, @column, N'COLUMN') END;";

/// The tables script 150 grants on only when `OBJECT_ID(obj, N'U')` finds a user table (and
/// that the `TxnShiftGrants` exists check skips the same way). RT-2406: at An Lâm Ninh Vân Bay
/// `dbo.DailyCashLog` is not a user table, so the setup granted nothing, the exists check read
/// "applied" and `HAS_PERMS_BY_NAME` on the other object read 0: SQL_GRANTS_MISSING
/// (fingerprint 2c662a12016d4291) on every service start for a grant no script can give.
pub const USER_TABLE_GUARDED: [&str; 3] =
    ["dbo.CashierShift", "dbo.ShiftMoney", "dbo.DailyCashLog"];

/// A [`USER_TABLE_GUARDED`] permission: NULL (not reported, as script 150 grants nothing) when
/// the object is seen and is not a user table.
pub const USER_TABLE_PROBE_SQL: &str = "SELECT CASE WHEN OBJECT_ID(@obj) IS NOT NULL AND OBJECT_ID(@obj, N'U') IS NULL THEN NULL ELSE HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission) END;";

/// A [`USER_TABLE_GUARDED`] column permission: NULL when the object is seen and is not a user
/// table, or is a user table that lacks the column (script 150 guards each column with
/// `COL_LENGTH`).
pub const USER_TABLE_COLUMN_PROBE_SQL: &str = "SELECT CASE WHEN (OBJECT_ID(@obj) IS NOT NULL AND OBJECT_ID(@obj, N'U') IS NULL) OR (OBJECT_ID(@obj, N'U') IS NOT NULL AND COL_LENGTH(@obj, @column) IS NULL) THEN NULL ELSE HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission, @column, N'COLUMN') END;";

/// The probe of one [`CHECKED`] entry.
pub fn checked_probe_sql(obj: &str, column: Option<&str>) -> &'static str {
    let guarded = USER_TABLE_GUARDED.contains(&obj);
    match (column, guarded) {
        (None, false) => "SELECT HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission);",
        (None, true) => USER_TABLE_PROBE_SQL,
        // HAS_PERMS_BY_NAME reads 0 for a column the build lacks (PONumber on an
        // old build, RT-1425): such a column has nothing to grant and is NULL here.
        (Some(_), false) => MONEY_COLUMN_PROBE_SQL,
        (Some(_), true) => USER_TABLE_COLUMN_PROBE_SQL,
    }
}

/// The real grants probe (`SqlOrderGrantsProbe`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlOrderGrantsProbe;

impl OrderGrantsProbe for SqlOrderGrantsProbe {
    fn missing(
        &self,
        instance: &str,
        database: &str,
        password: &str,
        ctx: &Ctx,
    ) -> Result<Vec<String>> {
        let mut c = connect(&agent_connection(instance, database, password), ctx)?;
        let mut missing = Vec::new();
        for (obj, permission, column) in CHECKED {
            let mut params = vec![Param::new("obj", obj), Param::new("permission", permission)];
            if let Some(col) = column {
                params.push(Param::new("column", col));
            }
            let sql = checked_probe_sql(obj, column);
            let r = run(&mut c, sql, &params, PROBE_TIMEOUT, ctx)?;
            let granted = r.rows().first().and_then(|row| row.value(0)).cloned();
            // NULL: the object is not in this build, which no grant can fix.
            if granted == Some(dl_tds::Value::I32(0)) {
                missing.push(match column {
                    None => format!("{permission} {obj}"),
                    Some(col) => format!("{permission} {obj}({col})"),
                });
            }
        }
        // The money verbs (180_money_grants.sql, ADR 0174): a store enrolled before 1.3.48
        // lacks them, and the old four checks above would call its grants complete.
        for (table, permission, columns) in super::admin::MONEY_GRANTS {
            let obj = format!("dbo.{table}");
            // A column grant is probed per column: on the table it reads 0 although every
            // column the batches write is granted. NULL (no such column) is not reported.
            let targets: Vec<Option<&str>> = if columns.is_empty() {
                vec![None]
            } else {
                columns.iter().map(|c| Some(*c)).collect()
            };
            for column in targets {
                let mut params = vec![
                    Param::new("obj", obj.as_str()),
                    Param::new("permission", *permission),
                ];
                let sql = match column {
                    // Script 180 grants only on a user table (and an existing column); a view or
                    // synonym of the name, or a column the build lacks, has nothing to grant.
                    None => USER_TABLE_PROBE_SQL,
                    Some(col) => {
                        params.push(Param::new("column", col));
                        MONEY_GRANT_COLUMN_PROBE_SQL
                    }
                };
                let r = run(&mut c, sql, &params, PROBE_TIMEOUT, ctx)?;
                if r.rows().first().and_then(|row| row.value(0)) == Some(&dl_tds::Value::I32(0)) {
                    missing.push(match column {
                        None => format!("{permission} {obj}"),
                        Some(col) => format!("{permission} {obj}({col})"),
                    });
                }
            }
        }
        let r = run(&mut c, COUNTER_GRANTS_SQL, &[], PROBE_TIMEOUT, ctx)?;
        let names: Vec<dl_tds::Value> = r
            .rows()
            .iter()
            .filter_map(|row| row.value(0).cloned())
            .collect();
        missing.extend(counter_grants_missing(&names));
        let r = run(&mut c, FULL_RW_SQL, &[], PROBE_TIMEOUT, ctx)?;
        let row = r.rows().first();
        missing.extend(full_rw_missing(
            row.and_then(|row| row.value(0)),
            row.and_then(|row| row.value(1)),
        ));
        Ok(missing)
    }
}

/// `SqlPermissionDenied.Is`: 229 object, 230 column, 262 database.
pub fn is_permission_denied(f: &SqlFailure) -> bool {
    f.errors.iter().any(|e| matches!(e.number, 229 | 230 | 262))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_probes_still_report_an_object_the_login_cannot_see() {
        const SEEN_NOT_USER_TABLE: &str =
            "OBJECT_ID(@obj) IS NOT NULL AND OBJECT_ID(@obj, N'U') IS NULL";
        // Review of PR #385: pda_sync reads OBJECT_ID(@obj, N'U') as NULL on a table it has
        // no rights on, so the skip needs the object seen (OBJECT_ID(@obj)) and not a table.
        for sql in [USER_TABLE_PROBE_SQL, USER_TABLE_COLUMN_PROBE_SQL] {
            assert!(sql.contains(SEEN_NOT_USER_TABLE), "{sql}");
            assert!(!sql.contains("WHEN OBJECT_ID(@obj, N'U') IS NULL"), "{sql}");
            assert!(!sql.contains("OR COL_LENGTH"), "{sql}");
        }
        assert!(
            USER_TABLE_COLUMN_PROBE_SQL.contains(
                "OBJECT_ID(@obj, N'U') IS NOT NULL AND COL_LENGTH(@obj, @column) IS NULL"
            )
        );
    }

    #[test]
    fn shift_and_cash_log_probes_skip_what_script_150_cannot_grant() {
        // RT-2406: every object script 150 guards with OBJECT_ID(.., N'U') is probed the same
        // way, so a non-table DailyCashLog reads NULL instead of a permanent 0.
        let script = include_str!("../../assets/sql/150_txn_shift_grants.sql");
        for obj in USER_TABLE_GUARDED {
            assert!(
                script.contains(&format!("IF OBJECT_ID(N'{obj}', N'U') IS NOT NULL")),
                "{obj}"
            );
        }
        for (obj, _, column) in CHECKED {
            let sql = checked_probe_sql(obj, column);
            let in_150 = script.contains(&format!("ON OBJECT::{obj} "));
            assert_eq!(
                sql.contains("OBJECT_ID(@obj, N'U') IS NULL"),
                in_150,
                "{obj}"
            );
            if column.is_some() {
                assert!(sql.contains("COL_LENGTH(@obj, @column) IS NULL"), "{obj}");
            }
        }
        assert_eq!(
            checked_probe_sql("dbo.DailyCashLog", None),
            USER_TABLE_PROBE_SQL
        );
        assert_eq!(
            checked_probe_sql("dbo.PostITrn", None),
            "SELECT HAS_PERMS_BY_NAME(@obj, N'OBJECT', @permission);"
        );
    }

    #[test]
    fn full_rw_probe_reports_only_a_wide_writer_role_or_execute_still_held() {
        assert!(FULL_RW_SQL.contains("1 - IS_MEMBER(N'db_datawriter')"));
        assert!(FULL_RW_SQL.contains("HAS_PERMS_BY_NAME(NULL, N'DATABASE', N'EXECUTE')"));
        let (no, yes) = (dl_tds::Value::I32(0), dl_tds::Value::I32(1));
        assert_eq!(
            full_rw_missing(Some(&no), Some(&no)),
            ["REVOKE ROLE db_datawriter", "REVOKE EXECUTE DATABASE"]
        );
        assert!(full_rw_missing(Some(&yes), Some(&yes)).is_empty());
        assert!(full_rw_missing(Some(&dl_tds::Value::Null), None).is_empty());
    }

    #[test]
    fn counter_grants_probe_names_each_counter_pda_sync_may_not_update() {
        // A sequence without a grant is invisible to pda_sync: the RVC list names it.
        assert!(COUNTER_GRANTS_SQL.contains("FROM dbo.Para"));
        assert!(COUNTER_GRANTS_SQL.contains("(VALUES (N'LastCheck'), (N'LastTrn'))"));
        assert!(
            COUNTER_GRANTS_SQL
                .contains("CASE x.type WHEN 'U' THEN N'INSERT' ELSE N'UPDATE' END) = 0")
        );
        assert!(COUNTER_GRANTS_SQL.starts_with("SELECT "));
        assert!(!COUNTER_GRANTS_SQL.contains("NEXT VALUE"));
        assert_eq!(
            counter_grants_missing(&[
                dl_tds::Value::String("INSERT dbo.LastCheck4".into()),
                dl_tds::Value::Null,
                dl_tds::Value::String("UPDATE dbo.LastTrn4".into()),
            ]),
            ["INSERT dbo.LastCheck4", "UPDATE dbo.LastTrn4"]
        );
    }

    #[test]
    fn login_failures_name_their_cause() {
        assert!(describe_login_failure(18456, "SMILE_POS", None).contains("mixed mode"));
        assert_eq!(
            describe_login_failure(4060, "SMILE_POS", None),
            "pda_sync signed in but cannot open database SMILE_POS (error 4060). Run enroll again as a SQL Server administrator."
        );
        assert!(
            describe_login_failure(229, "SMILE_POS", Some(CAPTURED_TABLE))
                .starts_with("pda_sync may not read dbo.TmpInvoice in SMILE_POS (error 229).")
        );
        assert_eq!(
            describe_login_failure(53, "SMILE_POS", None),
            "pda_sync could not connect to database SMILE_POS (error 53)."
        );
        assert_eq!(
            describe_login_failure(53, "SMILE_POS", Some("dbo.Pda_SyncState")),
            "pda_sync could not read dbo.Pda_SyncState in SMILE_POS (error 53)."
        );
        let e = login_failure(208, "D", Some("dbo.X"));
        assert_eq!(e.code(), codes::SQL_LOGIN_VERIFY_FAILED);
        assert!(e.message().ends_with(" The enrollment code was not used."));
        assert!(is_permission_denied(&SqlFailure::single(262, 14, "x")));
        assert!(!is_permission_denied(&SqlFailure::single(208, 16, "x")));
    }
}
