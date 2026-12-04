//! [`ArCorrectionUnit`] on the command transaction (RT-1772, ADR 0239). The log table
//! `dbo.Pda_ArCorrectionLog` (script 280) lives in the POS database; the AR database is the one
//! `txn.ar_post_invoice` resolves (`GlobPara ARDatabase`, checked, bracketed: the only
//! interpolated text). The writes need script 285 (SELECT/DELETE on `ARApply`, SELECT and UPDATE
//! of `ClientFolioNum` only on `ARTransactionDetail`, SELECT on `ARInvoicePayment`, EXECUTE on
//! `ARReCalculateBalance`). The `ARApply` columns (`ClientFolioNum`, `InvoicePaymentNum` = the
//! invoice, `PaymentNum`, `ApplyAmount`) are ASSUMED: no POS WIN source or AR schema is in the
//! repo, so [`SCHEMA_SQL`] refuses any other shape. Unverified on a real AR database.

use dl_tds::{Param, ParamValue};

use super::ar_correction::{
    ArApplication, ArCorrectionLogRow, ArCorrectionLogged, ArCorrectionUnit, ArInvoiceHolding,
};
use super::error::{CommandError, Result};
use super::fo_inhouse::is_database_name;
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::sql_txn_room_charge::fo;
use crate::util::ctx::Ctx;

/// The correction's log row, update-locked (a concurrent send of the same key waits).
pub const LOCK_LOG_SQL: &str = "SELECT Kind, Outcome, AccountNo, ToAccountNo, InvoiceNum, PaymentNum, Amount, RowsTouched, ArDatabase FROM dbo.Pda_ArCorrectionLog WITH (UPDLOCK, HOLDLOCK) WHERE CorrectionKey = @Key;";

/// One log row.
pub const SAVE_LOG_SQL: &str = "INSERT INTO dbo.Pda_ArCorrectionLog (CorrectionKey, Kind, Outcome, AccountNo, ToAccountNo, InvoiceNum, PaymentNum, Amount, RowsTouched, ArDatabase, ReversesKey, Reason, Actor, Approver, CommandId) VALUES (@Key, @Kind, @Outcome, @AccountNo, @ToAccountNo, @InvoiceNum, @PaymentNum, @Amount, @Rows, @Database, @Reverses, @Reason, @Actor, @Approver, @CommandId);";

/// The shape the writes are known to fit, read from the AR database's catalog: the four
/// `ARApply` columns used, the four `ARTransactionDetail` columns used, the `ARInvoicePayment`
/// key, and no account column on that head (a transfer moves the detail rows only, so a head
/// that also held the account would be left behind). Confirmed = 4, 4, 1, 0.
pub const SCHEMA_SQL: &str = "SELECT
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARApply', N'U') AND c.name IN (N'ClientFolioNum', N'InvoicePaymentNum', N'PaymentNum', N'ApplyAmount')) AS ApplyColumns,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARTransactionDetail', N'U') AND c.name IN (N'ClientFolioNum', N'InvoicePaymentNum', N'InvoicePaymentFlag', N'TransactionAmount')) AS DetailColumns,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARInvoicePayment', N'U') AND c.name = N'InvoicePaymentNum') AS HeadKey,
 (SELECT COUNT(*) FROM {0}.sys.columns c WHERE c.object_id = OBJECT_ID(N'{0}.dbo.ARInvoicePayment', N'U') AND c.name = N'ClientFolioNum') AS HeadAccount;";

/// The `ARApply` rows of one payment on one invoice of an account, update-locked.
pub const APPLICATION_SQL: &str = "SELECT COUNT(*), ISNULL(SUM(CAST(ApplyAmount AS decimal(20,2))), 0) FROM {0}.dbo.ARApply WITH (UPDLOCK, HOLDLOCK) WHERE CAST(ClientFolioNum AS bigint) = @Account AND InvoicePaymentNum = @Invoice AND PaymentNum = @Payment;";

/// `arunapplypayment`: those rows go; answers how many.
pub const DELETE_APPLICATION_SQL: &str = "DELETE FROM {0}.dbo.ARApply WHERE CAST(ClientFolioNum AS bigint) = @Account AND InvoicePaymentNum = @Invoice AND PaymentNum = @Payment;
SELECT @@ROWCOUNT;";

/// The detail rows of one invoice, update-locked: all of them, those that are invoice rows
/// (`InvoicePaymentFlag` 1, as `txn.ar_post_invoice` writes) on the account and their sum, and
/// the `ARApply` rows naming the invoice.
pub const INVOICE_SQL: &str = "SELECT COUNT(*),
 ISNULL(SUM(CASE WHEN CAST(d.ClientFolioNum AS bigint) = @Account AND d.InvoicePaymentFlag = 1 THEN 1 ELSE 0 END), 0),
 ISNULL(SUM(CASE WHEN CAST(d.ClientFolioNum AS bigint) = @Account AND d.InvoicePaymentFlag = 1 THEN CAST(d.TransactionAmount AS decimal(20,2)) ELSE 0 END), 0),
 (SELECT COUNT(*) FROM {0}.dbo.ARApply a WITH (UPDLOCK, HOLDLOCK) WHERE a.InvoicePaymentNum = @Invoice)
FROM {0}.dbo.ARTransactionDetail d WITH (UPDLOCK, HOLDLOCK) WHERE d.InvoicePaymentNum = @Invoice;";

/// `arfoliotransfer`: the invoice's detail rows change account (the only column written).
pub const MOVE_SQL: &str = "UPDATE {0}.dbo.ARTransactionDetail SET ClientFolioNum = @To WHERE InvoicePaymentNum = @Invoice AND CAST(ClientFolioNum AS bigint) = @From;
SELECT @@ROWCOUNT;";

fn varchar(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

fn big(name: &str, v: i64) -> Param {
    Param::new(name, ParamValue::I64(Some(v)))
}

fn checked(database: &str) -> Result<&str> {
    if is_database_name(database) {
        Ok(database)
    } else {
        Err(CommandError::invalid("The AR database name is not valid."))
    }
}

/// The first value of the first row as an integer (0 when absent).
fn count(r: &dl_tds::Results) -> Result<i64> {
    sql::scalar(r).map_or(Ok(0), sql::to_i64)
}

impl ArCorrectionUnit for SqlSiteCommandUnit<'_> {
    fn lock_correction_log(&mut self, key: &str, ctx: &Ctx) -> Result<Option<ArCorrectionLogged>> {
        let r = sql::query(self.c, LOCK_LOG_SQL, &[varchar("Key", key)], ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(None);
        };
        let opt = |i| sql::value(row, i).map(sql::to_i64).transpose();
        Ok(Some(ArCorrectionLogged {
            kind: sql::text(row, 0).unwrap_or_default().trim().to_owned(),
            outcome: sql::text(row, 1).unwrap_or_default().trim().to_owned(),
            account_no: sql::int64(row, 2)?,
            to_account_no: opt(3)?,
            invoice_num: sql::int64(row, 4)?,
            payment_num: opt(5)?,
            amount: sql::number(row, 6)?,
            rows: sql::int64(row, 7)?,
            database: sql::text(row, 8).unwrap_or_default().trim().to_owned(),
        }))
    }

    fn save_correction_log(&mut self, row: &ArCorrectionLogRow<'_>, ctx: &Ctx) -> Result<()> {
        let l = &row.logged;
        let params = [
            varchar("Key", row.key),
            varchar("Kind", &l.kind),
            varchar("Outcome", &l.outcome),
            big("AccountNo", l.account_no),
            Param::new("ToAccountNo", ParamValue::I64(l.to_account_no)),
            big("InvoiceNum", l.invoice_num),
            Param::new("PaymentNum", ParamValue::I64(l.payment_num)),
            Param::new("Amount", ParamValue::Decimal(Some(l.amount))),
            big("Rows", l.rows),
            Param::new(
                "Database",
                ParamValue::VarChar(Some(l.database.clone()).filter(|d| !d.is_empty())),
            ),
            Param::new(
                "Reverses",
                ParamValue::VarChar(row.reverses.map(str::to_owned)),
            ),
            Param::new("Reason", ParamValue::String(Some(row.reason.to_owned()))),
            Param::new("Actor", ParamValue::String(Some(row.actor.to_owned()))),
            Param::new(
                "Approver",
                ParamValue::String(row.approver.map(str::to_owned)),
            ),
            Param::new("CommandId", row.command_id),
        ];
        sql::execute(self.c, SAVE_LOG_SQL, &params, ctx)?;
        Ok(())
    }

    fn correction_schema_confirmed(&mut self, database: &str, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(self.c, &fo(SCHEMA_SQL, checked(database)?), &[], ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(false);
        };
        let n = |i| sql::value(row, i).map(sql::to_i64).transpose();
        Ok(n(0)? == Some(4) && n(1)? == Some(4) && n(2)? == Some(1) && n(3)? == Some(0))
    }

    fn lock_application(
        &mut self,
        database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        ctx: &Ctx,
    ) -> Result<ArApplication> {
        let params = [
            big("Account", account_no),
            big("Invoice", invoice_num),
            big("Payment", payment_num),
        ];
        let r = sql::query(
            self.c,
            &fo(APPLICATION_SQL, checked(database)?),
            &params,
            ctx,
        )?;
        let Some(row) = r.rows().first() else {
            return Ok(ArApplication {
                rows: 0,
                amount: dl_decimal::Decimal::ZERO,
            });
        };
        Ok(ArApplication {
            rows: sql::int64(row, 0)?,
            amount: sql::number(row, 1)?,
        })
    }

    fn delete_application(
        &mut self,
        database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        ctx: &Ctx,
    ) -> Result<i64> {
        let params = [
            big("Account", account_no),
            big("Invoice", invoice_num),
            big("Payment", payment_num),
        ];
        let r = sql::query(
            self.c,
            &fo(DELETE_APPLICATION_SQL, checked(database)?),
            &params,
            ctx,
        )?;
        count(&r)
    }

    fn lock_invoice(
        &mut self,
        database: &str,
        invoice_num: i64,
        account_no: i64,
        ctx: &Ctx,
    ) -> Result<ArInvoiceHolding> {
        let params = [big("Invoice", invoice_num), big("Account", account_no)];
        let r = sql::query(self.c, &fo(INVOICE_SQL, checked(database)?), &params, ctx)?;
        let Some(row) = r.rows().first() else {
            return Ok(ArInvoiceHolding {
                rows: 0,
                on_account: 0,
                amount: dl_decimal::Decimal::ZERO,
                applied: 0,
            });
        };
        Ok(ArInvoiceHolding {
            rows: sql::int64(row, 0)?,
            on_account: sql::int64(row, 1)?,
            amount: sql::number(row, 2)?,
            applied: sql::int64(row, 3)?,
        })
    }

    fn move_invoice(
        &mut self,
        database: &str,
        invoice_num: i64,
        from: i64,
        to: i64,
        ctx: &Ctx,
    ) -> Result<i64> {
        let params = [
            big("Invoice", invoice_num),
            big("From", from),
            big("To", to),
        ];
        let r = sql::query(self.c, &fo(MOVE_SQL, checked(database)?), &params, ctx)?;
        count(&r)
    }
}
