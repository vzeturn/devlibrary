//! [`ArPostUnit`] on the command transaction (RT-1558 S031). The log table `dbo.Pda_ArPostLog`
//! (script 250) lives in the POS database; the AR database is `GlobPara ARDatabase` (the outlet's
//! row first, then row 0: the `fo.ar_search` resolution, ADR 0200), checked against
//! `^[A-Za-z0-9_]+$` and `HAS_DBACCESS` and bracketed, the only interpolated text. The writes are
//! POS WIN's `PostARAPInvoice` / `DeleteARInvoice` (column lists from the 2026-09-22 parity plan:
//! unverified on a real AR database) and need script 255 (SELECT on `CLIENT`, SELECT/INSERT/DELETE
//! on `ARInvoicePayment`/`ARTransactionDetail`, EXECUTE on `ARReCalculateBalance`).

use dl_tds::{Param, ParamValue, Value};

use super::ar_post_invoice::{ArInvoiceCall, ArPostLogRow, ArPostLogged, ArPostUnit};
use super::error::{CommandError, Result};
use super::fo_inhouse::is_database_name;
use super::sql;
use super::sql_fo_ar::resolve_database;
use super::sql_store::SqlSiteCommandUnit;
use super::sql_txn_room_charge::fo;
use crate::util::ctx::Ctx;

/// The posting's log row, update-locked (a concurrent send of the same key waits).
pub const LOCK_LOG_SQL: &str = "SELECT Outcome, AccountNo, Amount, InvoicePaymentNum, ArDatabase FROM dbo.Pda_ArPostLog WITH (UPDLOCK, HOLDLOCK) WHERE PostKey = @Key;";

/// One log row.
pub const SAVE_LOG_SQL: &str = "INSERT INTO dbo.Pda_ArPostLog (PostKey, Outcome, AccountNo, Amount, InvoicePaymentNum, ArDatabase, Reference, ReversesKey, CommandId) VALUES (@Key, @Outcome, @AccountNo, @Amount, @Invoice, @Database, @Reference, @Reverses, @CommandId);";

/// `GlobPara ARNotPostToDB` of the outlet (its row first, then row 0, then any).
pub const NOT_POSTED_SQL: &str = "SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'ARNotPostToDB' ORDER BY CASE WHEN ISNULL(RVC, 0) = @Rvc THEN 0 WHEN ISNULL(RVC, 0) = 0 THEN 1 ELSE 2 END;";

/// The account is an A/R `CLIENT` row (the `fo.ar_search` filter).
pub const ACCOUNT_SQL: &str = "SELECT COUNT(*) FROM {0}.dbo.CLIENT WHERE CAST(ClientFolioNum AS bigint) = @Account AND ISNULL(IsAR, 0) = 1 AND ISNULL(Deleted, 0) = 0;";

/// The shape [`INVOICE_SQL`] is known to fit, read from the AR database's catalog: the head's
/// identity `InvoicePaymentNum`, the head's other required columns (NOT NULL, no default, not
/// identity / computed / rowversion: must be 0, since the parity plan names no head column), the
/// nine detail columns written, and the detail's other required columns (must be 0).
pub const SCHEMA_SQL: &str = "SELECT
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARInvoicePayment', N'U') AND c.name = N'InvoicePaymentNum' AND c.is_identity = 1) AS HeadIdentity,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARInvoicePayment', N'U') AND c.is_nullable = 0 AND c.is_identity = 0 AND c.is_computed = 0 AND c.default_object_id = 0 AND c.system_type_id <> 189) AS HeadRequired,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARTransactionDetail', N'U') AND c.name IN (N'ClientFolioNum', N'InvoicePaymentNum', N'FolioBalanceCode', N'InvoicePaymentFlag', N'TransactionCode', N'TransactionAmount', N'RefNumber', N'TransactionDate', N'PostingClerkID')) AS DetailColumns,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARTransactionDetail', N'U') AND c.is_nullable = 0 AND c.is_identity = 0 AND c.is_computed = 0 AND c.default_object_id = 0 AND c.system_type_id <> 189 AND c.name NOT IN (N'ClientFolioNum', N'InvoicePaymentNum', N'FolioBalanceCode', N'InvoicePaymentFlag', N'TransactionCode', N'TransactionAmount', N'RefNumber', N'TransactionDate', N'PostingClerkID')) AS DetailRequired;";

/// `PostARAPInvoice`: the invoice head (its identity is the `InvoicePaymentNum`), then the 903
/// detail; answers the new `InvoicePaymentNum`. A head without an identity is a vendor error.
pub const INVOICE_SQL: &str = "INSERT INTO {0}.dbo.ARInvoicePayment DEFAULT VALUES;
DECLARE @Inv BIGINT = CAST(SCOPE_IDENTITY() AS BIGINT);
IF @Inv IS NULL BEGIN RAISERROR(N'[#50031] ARInvoicePayment returned no identity.', 16, 1); RETURN; END;
INSERT INTO {0}.dbo.ARTransactionDetail (ClientFolioNum, InvoicePaymentNum, FolioBalanceCode, InvoicePaymentFlag, TransactionCode, TransactionAmount, RefNumber, TransactionDate, PostingClerkID)
VALUES (@Account, @Inv, 'A', 1, 903, @Amount, @Ref, GETDATE(), @Clerk);
SELECT @Inv;";

/// `DeleteARInvoice`, narrowed to the one invoice this agent wrote for the reversed key.
pub const DELETE_SQL: &str = "DELETE FROM {0}.dbo.ARTransactionDetail WHERE InvoicePaymentNum = @Inv AND TransactionCode = 903 AND CAST(ClientFolioNum AS bigint) = @Account;
DELETE FROM {0}.dbo.ARInvoicePayment WHERE InvoicePaymentNum = @Inv;";

/// The vendor balance refresh of one account (`CLIENT.ARBalance`).
pub const RECALC_SQL: &str = "EXEC {0}.dbo.ARReCalculateBalance @ClientFolioNum = @Account;";

fn varchar(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

fn checked(database: &str) -> Result<&str> {
    if is_database_name(database) {
        Ok(database)
    } else {
        Err(CommandError::invalid("The AR database name is not valid."))
    }
}

/// The parameters of [`INVOICE_SQL`].
pub fn invoice_parameters(call: &ArInvoiceCall<'_>) -> Vec<Param> {
    vec![
        Param::new("Account", ParamValue::I64(Some(call.account_no))),
        Param::new("Amount", ParamValue::Decimal(Some(call.amount))),
        varchar("Ref", &call.check_no.to_string()),
        varchar("Clerk", call.clerk),
    ]
}

impl ArPostUnit for SqlSiteCommandUnit<'_> {
    fn lock_ar_log(&mut self, post_key: &str, ctx: &Ctx) -> Result<Option<ArPostLogged>> {
        let r = sql::query(self.c, LOCK_LOG_SQL, &[varchar("Key", post_key)], ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(None);
        };
        Ok(Some(ArPostLogged {
            outcome: sql::text(row, 0).unwrap_or_default().trim().to_owned(),
            account_no: sql::int64(row, 1)?,
            amount: sql::number(row, 2)?,
            invoice_payment_num: sql::value(row, 3).map(sql::to_i64).transpose()?,
            database: sql::text(row, 4).unwrap_or_default().trim().to_owned(),
        }))
    }

    fn save_ar_log(&mut self, row: &ArPostLogRow<'_>, ctx: &Ctx) -> Result<()> {
        let params = [
            varchar("Key", row.post_key),
            varchar("Outcome", &row.logged.outcome),
            Param::new("AccountNo", ParamValue::I64(Some(row.logged.account_no))),
            Param::new("Amount", ParamValue::Decimal(Some(row.logged.amount))),
            Param::new("Invoice", ParamValue::I64(row.logged.invoice_payment_num)),
            Param::new(
                "Database",
                ParamValue::VarChar(Some(row.logged.database.clone()).filter(|d| !d.is_empty())),
            ),
            Param::new(
                "Reference",
                ParamValue::String(Some(row.reference.to_owned())),
            ),
            Param::new(
                "Reverses",
                ParamValue::VarChar(row.reverses.map(str::to_owned)),
            ),
            Param::new("CommandId", row.command_id),
        ];
        sql::execute(self.c, SAVE_LOG_SQL, &params, ctx)?;
        Ok(())
    }

    fn ar_not_posted(&mut self, rvc: i32, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(self.c, NOT_POSTED_SQL, &[Param::new("Rvc", rvc)], ctx)?;
        Ok(matches!(sql::scalar(&r), Some(Value::String(s)) if s.trim() == "1"))
    }

    fn ar_database(&mut self, rvc: i32, ctx: &Ctx) -> Result<Option<String>> {
        resolve_database(self.c, rvc, ctx)
    }

    fn ar_account_exists(&mut self, database: &str, account_no: i64, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(
            self.c,
            &fo(ACCOUNT_SQL, checked(database)?),
            &[Param::new("Account", ParamValue::I64(Some(account_no)))],
            ctx,
        )?;
        Ok(match sql::scalar(&r) {
            Some(v) => sql::to_i64(v)? > 0,
            None => false,
        })
    }

    fn ar_schema_confirmed(&mut self, database: &str, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(self.c, &fo(SCHEMA_SQL, checked(database)?), &[], ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(false);
        };
        let n = |i| sql::value(row, i).map(sql::to_i64).transpose();
        Ok(n(0)? == Some(1) && n(1)? == Some(0) && n(2)? == Some(9) && n(3)? == Some(0))
    }

    fn write_ar_invoice(
        &mut self,
        database: &str,
        call: &ArInvoiceCall<'_>,
        ctx: &Ctx,
    ) -> Result<i64> {
        let r = sql::query(
            self.c,
            &fo(INVOICE_SQL, checked(database)?),
            &invoice_parameters(call),
            ctx,
        )?;
        match sql::scalar(&r) {
            Some(v) => sql::to_i64(v),
            None => Err(CommandError::invalid(
                "The AR invoice write returned no InvoicePaymentNum.",
            )),
        }
    }

    fn delete_ar_invoice(
        &mut self,
        database: &str,
        invoice_payment_num: i64,
        account_no: i64,
        ctx: &Ctx,
    ) -> Result<()> {
        sql::execute(
            self.c,
            &fo(DELETE_SQL, checked(database)?),
            &[
                Param::new("Inv", ParamValue::I64(Some(invoice_payment_num))),
                Param::new("Account", ParamValue::I64(Some(account_no))),
            ],
            ctx,
        )?;
        Ok(())
    }

    fn recalculate_ar_balance(&mut self, database: &str, account_no: i64, ctx: &Ctx) -> Result<()> {
        sql::execute(
            self.c,
            &fo(RECALC_SQL, checked(database)?),
            &[Param::new("Account", ParamValue::I64(Some(account_no)))],
            ctx,
        )?;
        Ok(())
    }
}
