//! `SqlFoArSource` (RT-1558 S030, ADR 0200): `fo.ar_search` on the store's AR database as
//! `pda_sync` (SELECT on `CLIENT`, already checked by the BO grants). The database is
//! `dbo.GlobPara ARDatabase` of the POS database (the vendor's `MbrArDatabaseResolver`), the
//! outlet's own row first, then row 0; unset, not a plain identifier or without
//! `HAS_DBACCESS` it is refused, never guessed. It is the only interpolated text, bracketed, and
//! every value is a parameter. The connection never begins a transaction and nothing is
//! written. Names and the VAT code are legacy varchar, read as bytes and TCVN3-decoded.

use std::time::Duration;

use dl_tds::{Client, Param, ParamValue, Row, Value};

use super::error::Result;
use super::fo_ar::{AR_DATABASE_INVALID, FoArRead, FoArSource, filter, is_number};
use super::fo_common::{DATABASE_ACCESS_SQL, is_database_name};
use super::sql::{self, COMMAND_TIMEOUT};
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::FoArAccount;
use crate::util::ctx::Ctx;

/// Timeout of the `CLIENT` read.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A text search reads at most this many A/R accounts (by name) and filters the decoded
/// names here: TCVN3 bytes cannot be matched against the Unicode the clerk types in SQL.
pub const AR_CAP: i32 = 2000;

/// The columns read: account number, the three texts as bytes, the flags as int, the money.
macro_rules! columns {
    () => {
        concat!(
            "CAST(ClientFolioNum AS bigint) AS AccountNo,\n",
            "       CAST(LTRIM(RTRIM(COALESCE(ClientName, ''))) AS varbinary(400)) AS ClientName,\n",
            "       CAST(LTRIM(RTRIM(COALESCE(InvoiceName, ''))) AS varbinary(400)) AS InvoiceName,\n",
            "       CAST(LTRIM(RTRIM(COALESCE(VATCode, ''))) AS varbinary(100)) AS VATCode,\n",
            "       CAST(ISNULL(IsCompany, 0) AS int) AS IsCompany,\n",
            "       ISNULL(ARBalance, 0) AS ARBalance, ISNULL(CreditLimit, 0) AS CreditLimit,\n",
            "       CAST(ISNULL(CreditHoldFlag, 0) AS int) AS CreditHoldFlag"
        )
    };
}

/// The A/R accounts only: `IsAR = 1` and not deleted (azolo-pms `MM_Pos_SearchArClients`).
macro_rules! ar_only {
    () => {
        "\n  FROM {0}.dbo.CLIENT\n WHERE ISNULL(IsAR, 0) = 1 AND ISNULL(Deleted, 0) = 0\n"
    };
}

/// A number query (digits): the account number, or a VAT code of digits, matched exactly; the
/// account first. `{0}` is the bracketed database.
pub const SQL: &str = concat!(
    "SELECT TOP (@Limit) ",
    columns!(),
    ar_only!(),
    "   AND (CAST(ClientFolioNum AS bigint) = @No OR LTRIM(RTRIM(VATCode)) = @Q)\n",
    " ORDER BY CASE WHEN CAST(ClientFolioNum AS bigint) = @No THEN 0 ELSE 1 END, ClientName;"
);

/// A text query: reads up to [`AR_CAP`] A/R accounts and [`filter`] ranks the decoded texts.
pub const SQL_ALL: &str = concat!(
    "SELECT TOP (@Limit) ",
    columns!(),
    ar_only!(),
    " ORDER BY ClientName, ClientFolioNum;"
);

/// The AR database name: the outlet's `GlobPara` row first, then row 0, then any.
pub const AR_DATABASE_SQL: &str = concat!(
    "SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'ARDatabase'\n",
    " ORDER BY CASE WHEN ISNULL(RVC, 0) = @Rvc THEN 0 WHEN ISNULL(RVC, 0) = 0 THEN 1 ELSE 2 END;"
);

/// The AR database: `None` when `ARDatabase` is unset, not a plain identifier or the login has
/// no access to it (no default is guessed).
pub fn resolve_database(c: &mut Client, rvc: i32, ctx: &Ctx) -> Result<Option<String>> {
    let r = sql::query(c, AR_DATABASE_SQL, &[Param::new("Rvc", rvc)], ctx)?;
    let configured = match sql::scalar(&r) {
        Some(Value::String(s)) if is_database_name(s.trim()) => s.trim().to_owned(),
        _ => return Ok(None),
    };
    let access = sql::query(
        c,
        DATABASE_ACCESS_SQL,
        &[sql::text_param("Name", Some(&configured))],
        ctx,
    )?;
    Ok(matches!(sql::scalar(&access), Some(Value::I32(1))).then_some(configured))
}

/// The statement of a query: [`SQL`] for a number, [`SQL_ALL`] otherwise, on `[database]`.
pub fn statement(by_number: bool, database: &str) -> String {
    (if by_number { SQL } else { SQL_ALL }).replace("{0}", &format!("[{database}]"))
}

/// The parameters of [`statement`]: `@Limit` (the limit, or [`AR_CAP`] for a text) and, for a
/// number, `@No` (the account number, -1 when it does not fit a bigint) and `@Q` as `varchar`.
pub fn parameters(query: &str, limit: i32) -> Vec<Param> {
    if is_number(query) {
        vec![
            Param::new("Limit", limit),
            Param::new("No", query.parse::<i64>().unwrap_or(-1)),
            Param::new("Q", ParamValue::VarChar(Some(query.to_owned()))),
        ]
    } else {
        vec![Param::new("Limit", AR_CAP)]
    }
}

impl FoArSource for SqlSiteCommandStore {
    fn search(&self, rvc: i32, query: &str, limit: i32, ctx: &Ctx) -> Result<FoArRead> {
        let mut c = self.open(ctx)?;
        let r = (|| {
            let Some(database) = resolve_database(&mut c, rvc, ctx)? else {
                return Ok(FoArRead::refused(AR_DATABASE_INVALID));
            };
            let by_number = is_number(query);
            c.set_timeout(Some(TIMEOUT))?;
            let read = sql::query(
                &mut c,
                &statement(by_number, &database),
                &parameters(query, limit),
                ctx,
            );
            c.set_timeout(Some(COMMAND_TIMEOUT))?;
            let accounts = read?
                .rows()
                .iter()
                .map(account)
                .collect::<Result<Vec<_>>>()?;
            Ok(FoArRead {
                refusal: None,
                accounts: if by_number {
                    accounts
                } else {
                    filter(&accounts, query, limit)
                },
            })
        })();
        // A read leaves no transaction behind, so the connection is kept unless it broke.
        self.release(c);
        r
    }
}

/// One `CLIENT` row of [`SQL`] / [`SQL_ALL`].
pub fn account(row: &Row) -> Result<FoArAccount> {
    let text = |i| sql::bytes(row, i).map(tcvn3::decode).unwrap_or_default();
    Ok(FoArAccount {
        account_no: sql::int64(row, 0)?,
        name: text(1),
        invoice_name: text(2),
        vat_code: text(3),
        is_company: sql::int32(row, 4)? != 0,
        balance: sql::number(row, 5)?,
        credit_limit: sql::number(row, 6)?,
        credit_hold: sql::int32(row, 7)? != 0,
    })
}
