//! [`FoPostBatchUnit`] on the command transaction (RT-1558 S027, ADR 0217). The log table
//! `dbo.Pda_FoPostLog` (script 240) lives in the POS database; the Front Office database is the
//! RVC's `Para InterfaceDB` with `InterfaceType` 1 (the PostToSmile gate of ADR 0179: no
//! `SMILE_FO` default), checked against `^[A-Za-z0-9_]+$` and `HAS_DBACCESS` and bracketed, the
//! only interpolated text. The post is the PostToSmile call of the vendor
//! `PostInterfaceTransactionToFolio` (named parameters, no `ClerkID`/`GuestID`), with
//! `TransactionTime` = `HotelParameter.HotelDate`. Reads need script 195 (Folio,
//! FolioBalanceCode, FolioTransaction, EXECUTE) and 245 (CurrencyDef, HotelParameter).

use dl_tds::{Param, ParamValue, Value};

use super::error::{CommandError, Result};
use super::fo_inhouse::{DATABASE_ACCESS_SQL, is_database_name};
use super::fo_post_batch::{
    FoFolioFacts, FoInterface, FoPostBatchUnit, FoPostCall, FoPostLogRow, FoPostLogged,
    MAX_DECIMALS,
};
use super::sql;
use super::sql_order_residue::wall_clock;
use super::sql_store::SqlSiteCommandUnit;
use super::sql_txn_room_charge::fo;
use super::sqlreg::Reader;
use crate::contracts::DateTime;
use crate::util::ctx::Ctx;

/// The batch's log row, update-locked (a concurrent send of the same key waits).
pub const LOCK_LOG_SQL: &str = "SELECT Outcome, FolioNum, BalanceCode, PostedLines, PostedTotal FROM dbo.Pda_FoPostLog WITH (UPDLOCK, HOLDLOCK) WHERE PostKey = @Key;";

/// One log row.
pub const SAVE_LOG_SQL: &str = "INSERT INTO dbo.Pda_FoPostLog (PostKey, Outcome, FolioNum, BalanceCode, PostedLines, PostedTotal, ReversesKey, CommandId) VALUES (@Key, @Outcome, @FolioNum, @BalanceCode, @Lines, @Total, @Reverses, @CommandId);";

/// The RVC's `InterfaceType` and `InterfaceDB` (PostToSmile's gate reads).
pub const INTERFACE_SQL: &str = "SELECT (SELECT TOP 1 CASE WHEN LTRIM(RTRIM(ParaStr)) = '' THEN 0 WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) <= 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END FROM dbo.Para WHERE ParaName = 'InterfaceType' AND RVC = @Rvc) AS InterfaceType, (SELECT TOP 1 LEFT(LTRIM(RTRIM(ParaStr)), 128) FROM dbo.Para WHERE ParaName = 'InterfaceDB' AND RVC = @Rvc) AS InterfaceDB;";

/// `NoOfDec` of the Front Office base currency (`SMILE_Fo_PostPosBatch`), 2 when none is marked.
pub const DECIMALS_SQL: &str = "SELECT ISNULL((SELECT TOP (1) CAST(NoOfDec AS INT) FROM {0}.dbo.CurrencyDef WHERE IsBase = 1), 2);";

/// The folio's status and no-post flag, update-locked so the guard holds until commit.
pub const FOLIO_SQL: &str = "SELECT TOP (1) FolioStatus, ISNULL(NoPostFlag, 0) FROM {0}.dbo.Folio WITH (UPDLOCK, HOLDLOCK) WHERE FolioNum = @FolioNum;";

/// The folio's credit (RT-1558 S028, PMS `MM_PosFolioPostGuard`): `CreditLimit` (none = 0) and
/// the sum of its active (`'A'`) rows; always one row.
pub const CREDIT_SQL: &str = "SELECT CAST(ISNULL((SELECT MAX(CreditLimit) FROM {0}.dbo.Folio WHERE FolioNum = @FolioNum), 0) AS DECIMAL(28,2)) AS CreditLimit, CAST(ISNULL((SELECT SUM(TransactionAmount) FROM {0}.dbo.FolioTransaction WHERE FolioNum = @FolioNum AND FolioBalanceCode = 'A'), 0) AS DECIMAL(28,2)) AS Balance;";

/// The balance code is a `FolioBalanceCode` row.
pub const BALANCE_CODE_SQL: &str =
    "SELECT COUNT(*) FROM {0}.dbo.FolioBalanceCode WHERE BalanceCode = @Code;";

/// The hotel business date.
pub const HOTEL_DATE_SQL: &str =
    "SELECT TOP (1) CAST(HotelDate AS DATETIME) FROM {0}.dbo.HotelParameter;";

/// The PostToSmile vendor call (ADR 0179), named parameters only.
pub const POST_SQL: &str = "EXEC {0}.dbo.PostInterfaceTransactionToFolio
    @FolioNum = @FolioNum, @FolioBalanceCode = @Bal,
    @TransactionCode = @Major, @TransactionSubCode = @Minor, @RefNumber = @Ref,
    @TransactionAmount = @Amount, @SubAmount = @Sub, @TaxAmount = @Tax, @TaxCode = @TaxCode,
    @ServiceAmount = @Srv, @ServiceChargeCode = @SrvCode, @Count = @Count,
    @MealPeriodNumber = @Meal, @Comment = @Comment, @OriginAmount = @Org,
    @OriginCurrency = @OrgCur, @TransactionTime = @At, @RptExRate = @ExRate,
    @StsCode1 = @S1, @StsCode2 = @S2, @StsCode3 = @S3, @StsCode4 = @S4,
    @StsCode5 = @S5, @StsCode6 = @S6, @StsCode7 = @S7, @StsCode8 = @S8,
    @STaxAmount = @STax, @STaxCode = @STaxCode;";

fn varchar(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

fn decimal(name: &str, v: dl_decimal::Decimal) -> Param {
    Param::new(name, ParamValue::Decimal(Some(v)))
}

/// The parameters of [`POST_SQL`].
pub fn post_parameters(call: &FoPostCall<'_>) -> Result<Vec<Param>> {
    let l = call.line;
    let mut params = vec![
        varchar("FolioNum", &call.folio_num.to_string()),
        varchar("Bal", call.balance_code),
        varchar("Major", &l.trn_code.to_string()),
        varchar("Minor", &l.trn_sub_code.to_string()),
        varchar("Ref", &l.ref_number),
        decimal("Amount", l.amount),
        decimal("Sub", l.sub_amount),
        decimal("Tax", l.tax_amount),
        varchar("TaxCode", &l.tax_code),
        decimal("Srv", l.service_amount),
        varchar("SrvCode", &l.service_code),
        Param::new("Count", ParamValue::I32(Some(l.count))),
        Param::new("Meal", ParamValue::I32(Some(l.meal_period))),
        Param::new("Comment", ParamValue::String(Some(l.comment.clone()))),
        decimal("Org", l.origin_amount),
        varchar("OrgCur", &l.origin_currency),
        Param::new(
            "At",
            ParamValue::DateTime(Some(sql::wall_datetime(call.at)?)),
        ),
        decimal("ExRate", l.ex_rate),
    ];
    for (i, code) in l.sts_codes.iter().enumerate() {
        params.push(varchar(&format!("S{}", i + 1), code));
    }
    params.push(Param::new("STax", ParamValue::Decimal(l.stax_amount)));
    params.push(varchar("STaxCode", &l.stax_code));
    Ok(params)
}

fn checked(database: &str) -> Result<&str> {
    if is_database_name(database) {
        Ok(database)
    } else {
        Err(CommandError::invalid(
            "The Front Office database name is not valid.",
        ))
    }
}

/// The RVC's Front Office interface (PostToSmile's gate, ADR 0179): off when `InterfaceType`
/// is not 1 or `InterfaceDB` is blank, unreachable when the name is not a plain identifier or
/// the login has no access to it (shared with `fo.hotel_date`, RT-1610).
pub fn read_interface<R: Reader + ?Sized>(c: &mut R, rvc: i32, ctx: &Ctx) -> Result<FoInterface> {
    let r = c.read(INTERFACE_SQL, &[Param::new("Rvc", rvc)], ctx)?;
    let row = r
        .rows()
        .first()
        .ok_or_else(|| CommandError::invalid("The interface read returned no row."))?;
    let on = match sql::value(row, 0) {
        Some(v) => sql::to_i32(v)? == 1,
        None => false,
    };
    let database = sql::text(row, 1).unwrap_or_default().trim().to_owned();
    if !on || database.is_empty() {
        return Ok(FoInterface::Off);
    }
    if !is_database_name(&database) {
        return Ok(FoInterface::Unreachable);
    }
    let access = c.read(
        DATABASE_ACCESS_SQL,
        &[sql::text_param("Name", Some(&database))],
        ctx,
    )?;
    Ok(if matches!(sql::scalar(&access), Some(Value::I32(1))) {
        FoInterface::On(database)
    } else {
        FoInterface::Unreachable
    })
}

impl FoPostBatchUnit for SqlSiteCommandUnit<'_> {
    fn lock_post_log(&mut self, post_key: &str, ctx: &Ctx) -> Result<Option<FoPostLogged>> {
        let r = sql::query(self.c, LOCK_LOG_SQL, &[varchar("Key", post_key)], ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(None);
        };
        Ok(Some(FoPostLogged {
            outcome: sql::text(row, 0).unwrap_or_default().trim().to_owned(),
            folio_num: sql::int64(row, 1)?,
            balance_code: sql::text(row, 2).unwrap_or_default().trim().to_owned(),
            lines: sql::int32(row, 3)?,
            total: sql::number(row, 4)?,
        }))
    }

    fn save_post_log(&mut self, row: &FoPostLogRow<'_>, ctx: &Ctx) -> Result<()> {
        let params = [
            varchar("Key", row.post_key),
            varchar("Outcome", &row.logged.outcome),
            Param::new("FolioNum", ParamValue::I64(Some(row.logged.folio_num))),
            varchar("BalanceCode", &row.logged.balance_code),
            Param::new("Lines", ParamValue::I32(Some(row.logged.lines))),
            decimal("Total", row.logged.total),
            Param::new(
                "Reverses",
                ParamValue::VarChar(row.reverses.map(str::to_owned)),
            ),
            Param::new("CommandId", row.command_id),
        ];
        sql::execute(self.c, SAVE_LOG_SQL, &params, ctx)?;
        Ok(())
    }

    fn interface(&mut self, rvc: i32, ctx: &Ctx) -> Result<FoInterface> {
        read_interface(self.c, rvc, ctx)
    }

    fn base_decimals(&mut self, database: &str, ctx: &Ctx) -> Result<u32> {
        let r = sql::query(self.c, &fo(DECIMALS_SQL, checked(database)?), &[], ctx)?;
        let dec = match sql::scalar(&r) {
            Some(v) => sql::to_i32(v)?,
            None => 2,
        };
        Ok(u32::try_from(dec.clamp(0, MAX_DECIMALS as i32)).unwrap_or(2))
    }

    fn folio_facts(&mut self, database: &str, folio_num: i64, ctx: &Ctx) -> Result<FoFolioFacts> {
        let db = checked(database)?;
        let folio = [Param::new("FolioNum", ParamValue::I64(Some(folio_num)))];
        let r = sql::query(self.c, &fo(FOLIO_SQL, db), &folio, ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(FoFolioFacts::default());
        };
        let status = sql::value(row, 0).map(sql::to_i32).transpose()?;
        let no_post = sql::value(row, 1)
            .map(sql::to_i32)
            .transpose()?
            .unwrap_or(0)
            != 0;
        let credit = sql::query(self.c, &fo(CREDIT_SQL, db), &folio, ctx)?;
        let row = credit
            .rows()
            .first()
            .ok_or_else(|| CommandError::invalid("The folio credit read returned no row."))?;
        Ok(FoFolioFacts {
            status,
            no_post,
            credit_limit: sql::number(row, 0)?,
            balance: sql::number(row, 1)?,
        })
    }

    fn balance_code_exists(&mut self, database: &str, code: &str, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(
            self.c,
            &fo(BALANCE_CODE_SQL, checked(database)?),
            &[varchar("Code", code)],
            ctx,
        )?;
        Ok(match sql::scalar(&r) {
            Some(v) => sql::to_i32(v)? > 0,
            None => false,
        })
    }

    fn hotel_date(&mut self, database: &str, ctx: &Ctx) -> Result<Option<DateTime>> {
        let r = sql::query(self.c, &fo(HOTEL_DATE_SQL, checked(database)?), &[], ctx)?;
        match sql::scalar(&r) {
            None => Ok(None),
            Some(Value::DateTime(t)) => wall_clock(*t).map(Some),
            Some(other) => Err(CommandError::invalid(format!(
                "The store returned {} where a date was expected.",
                other.kind()
            ))),
        }
    }

    fn post_line(&mut self, database: &str, call: &FoPostCall<'_>, ctx: &Ctx) -> Result<()> {
        sql::execute(
            self.c,
            &fo(POST_SQL, checked(database)?),
            &post_parameters(call)?,
            ctx,
        )?;
        Ok(())
    }
}
