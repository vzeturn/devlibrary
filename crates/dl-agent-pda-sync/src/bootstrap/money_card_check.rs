//! The existence check of the money card grant script (port of the script 220 check of the
//! PDAOrder Rust agent, RT-1558 S033b, ADR 0208): the script is done once `pda_sync` holds its
//! grants on the money card tables and `MoneyCardAccount` columns the POS database has. A table
//! or column a build lacks has nothing to grant.

use super::admin::{COMMAND_TIMEOUT, run};
use super::error::{Error, Result};
use crate::util::ctx::Ctx;
use dl_tds::{Client, Param};

/// What script 220 grants on whole tables: (table, permission).
pub const MONEY_CARD_TABLE_GRANTS: [(&str, &str); 4] = [
    ("MoneyCardAccount", "SELECT"),
    ("MoneyCardAccount", "INSERT"),
    ("MoneyCardTrn", "SELECT"),
    ("MoneyCardTrn", "INSERT"),
];

/// The `MoneyCardAccount` columns script 220 grants UPDATE on: the vendor `CheckIn` fill of a
/// new account, then the `CheckOutPending` close of a leftover one.
pub const MONEY_CARD_UPDATE_COLUMNS: [&str; 19] = [
    "AccountID",
    "AccName",
    "AccNotes",
    "CreateTime",
    "CreateBy",
    "ValidFrom",
    "ValidTo",
    "AccountType",
    "AccountStatus",
    "CardDeposit",
    "CreateOnShift",
    "CreditLimit",
    "CardNumber",
    "CloseTime",
    "CloseBy",
    "CloseOnShift",
    "CardReturned",
    "COMode",
    "CONotes",
];

/// The script 220 check (`@name`): 1 once every table grant is held on each money card table
/// that exists and every listed `MoneyCardAccount` column that exists can be updated (a column
/// grant, or UPDATE on the whole table).
pub fn money_card_grants_query() -> String {
    let held = |permission: &str, column: &str| {
        format!(
            "EXISTS (SELECT 1 FROM sys.database_permissions p \
             JOIN sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = @name \
             WHERE p.class = 1 AND p.state = 'G' AND p.permission_name = '{permission}' AND {column})"
        )
    };
    let mut checks: Vec<String> = MONEY_CARD_TABLE_GRANTS
        .iter()
        .map(|(table, permission)| {
            let object = format!("OBJECT_ID(N'dbo.{table}', N'U')");
            format!(
                "({object} IS NULL OR {})",
                held(
                    permission,
                    &format!("p.minor_id = 0 AND p.major_id = {object}")
                )
            )
        })
        .collect();
    let columns: Vec<String> = MONEY_CARD_UPDATE_COLUMNS
        .iter()
        .map(|c| format!("N'{c}'"))
        .collect();
    checks.push(format!(
        "NOT EXISTS (SELECT 1 FROM sys.columns c WHERE c.object_id = OBJECT_ID(N'dbo.MoneyCardAccount', N'U') \
         AND c.name IN ({}) AND NOT {})",
        columns.join(", "),
        held("UPDATE", "p.major_id = c.object_id AND p.minor_id IN (0, c.column_id)")
    ));
    format!(
        "SELECT CASE WHEN {} THEN 1 ELSE 0 END",
        checks.join(" AND ")
    )
}

/// Script 220: done when [`money_card_grants_query`] answers 1.
pub(crate) fn money_card_grants_exist(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    let r = run(
        c,
        &money_card_grants_query(),
        &[Param::new("name", name)],
        COMMAND_TIMEOUT,
        ctx,
    )?;
    // `Convert.ToInt32(ExecuteScalar())`: no row is 0.
    let n = match r.rows().first() {
        Some(row) => row
            .get::<Option<i64>>(0)
            .map_err(|e| Error::unexpected("System.InvalidCastException", e.to_string()))?,
        None => None,
    };
    Ok(n.unwrap_or(0) == 1)
}
