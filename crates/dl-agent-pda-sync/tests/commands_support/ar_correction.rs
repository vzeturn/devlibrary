//! The in-memory A/R correction unit (RT-1772): the `dbo.Pda_ArCorrectionLog` rows and the AR
//! database's `ARApply` applications and `ARTransactionDetail` invoice rows (the accounts, the
//! AR database and the balance refreshes are the `ar_post` book's). Kept in the state so a
//! rollback restores it with the draft.

use std::collections::HashMap;

use dl_agent_pda_sync::commands::{
    ArApplication, ArCorrectionLogRow, ArCorrectionLogged, ArCorrectionUnit, ArInvoiceHolding,
    CommandError, Result,
};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;

use super::Unit;

/// One `ARApply` row: `payment_num` applied to `invoice_num` of `account_no`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeApply {
    pub account_no: i64,
    pub invoice_num: i64,
    pub payment_num: i64,
    pub amount: Decimal,
}

/// One `ARTransactionDetail` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeDetail {
    pub invoice_num: i64,
    pub account_no: i64,
    /// `InvoicePaymentFlag` (1 = invoice).
    pub flag: i32,
    pub amount: Decimal,
}

/// One `dbo.Pda_ArCorrectionLog` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCorrectionLog {
    pub logged: ArCorrectionLogged,
    pub reverses: Option<String>,
    pub reason: String,
    pub actor: String,
    pub approver: Option<String>,
}

/// The fake's AR applications and invoice rows plus the agent log.
#[derive(Debug, Clone)]
pub struct ArCorrectionBook {
    pub applies: Vec<FakeApply>,
    pub details: Vec<FakeDetail>,
    /// `dbo.Pda_ArCorrectionLog` by key.
    pub log: HashMap<String, FakeCorrectionLog>,
    /// The AR tables have the shape the writes fit.
    pub schema_confirmed: bool,
    /// A vendor write raises this SQL error number.
    pub fail_write: Option<i32>,
}

impl Default for ArCorrectionBook {
    fn default() -> Self {
        ArCorrectionBook {
            applies: Vec::new(),
            details: Vec::new(),
            log: HashMap::new(),
            schema_confirmed: true,
            fail_write: None,
        }
    }
}

impl ArCorrectionBook {
    /// The account of every detail row of `invoice_num`.
    pub fn owners(&self, invoice_num: i64) -> Vec<i64> {
        self.details
            .iter()
            .filter(|d| d.invoice_num == invoice_num)
            .map(|d| d.account_no)
            .collect()
    }
}

fn server_error(number: i32) -> CommandError {
    CommandError::Sql(
        dl_tds::Error::Server {
            number,
            state: 1,
            class: 16,
            message: format!("fake vendor error {number}"),
            server: "fake".into(),
            procedure: "ARApply".into(),
            line: 1,
        },
        Vec::new(),
    )
}

impl ArCorrectionUnit for Unit<'_> {
    fn lock_correction_log(&mut self, key: &str, _ctx: &Ctx) -> Result<Option<ArCorrectionLogged>> {
        self.owner.call(format!("ar_fix:lock:{key}"));
        Ok(self.s.ar_correction.log.get(key).map(|l| l.logged.clone()))
    }

    fn save_correction_log(&mut self, row: &ArCorrectionLogRow<'_>, _ctx: &Ctx) -> Result<()> {
        self.owner
            .call(format!("ar_fix:log:{}:{}", row.key, row.logged.outcome));
        if self.s.ar_correction.log.contains_key(row.key) {
            return Err(server_error(2627));
        }
        self.s.ar_correction.log.insert(
            row.key.to_owned(),
            FakeCorrectionLog {
                logged: row.logged.clone(),
                reverses: row.reverses.map(str::to_owned),
                reason: row.reason.to_owned(),
                actor: row.actor.to_owned(),
                approver: row.approver.map(str::to_owned),
            },
        );
        Ok(())
    }

    fn correction_schema_confirmed(&mut self, _database: &str, _ctx: &Ctx) -> Result<bool> {
        Ok(self.s.ar_correction.schema_confirmed)
    }

    fn lock_application(
        &mut self,
        _database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        _ctx: &Ctx,
    ) -> Result<ArApplication> {
        let rows: Vec<_> = self
            .s
            .ar_correction
            .applies
            .iter()
            .filter(|a| {
                a.account_no == account_no
                    && a.invoice_num == invoice_num
                    && a.payment_num == payment_num
            })
            .collect();
        Ok(ArApplication {
            rows: rows.len() as i64,
            amount: rows.iter().fold(Decimal::ZERO, |s, a| s + a.amount),
        })
    }

    fn delete_application(
        &mut self,
        _database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        _ctx: &Ctx,
    ) -> Result<i64> {
        let book = &mut self.s.ar_correction;
        if let Some(number) = book.fail_write {
            return Err(server_error(number));
        }
        let before = book.applies.len();
        book.applies.retain(|a| {
            !(a.account_no == account_no
                && a.invoice_num == invoice_num
                && a.payment_num == payment_num)
        });
        let removed = (before - book.applies.len()) as i64;
        self.owner.call(format!(
            "ar_fix:unapply:{invoice_num}:{payment_num}:{removed}"
        ));
        Ok(removed)
    }

    fn lock_invoice(
        &mut self,
        _database: &str,
        invoice_num: i64,
        account_no: i64,
        _ctx: &Ctx,
    ) -> Result<ArInvoiceHolding> {
        let book = &self.s.ar_correction;
        let rows: Vec<_> = book
            .details
            .iter()
            .filter(|d| d.invoice_num == invoice_num)
            .collect();
        let mine: Vec<_> = rows
            .iter()
            .filter(|d| d.account_no == account_no && d.flag == 1)
            .collect();
        Ok(ArInvoiceHolding {
            rows: rows.len() as i64,
            on_account: mine.len() as i64,
            amount: mine.iter().fold(Decimal::ZERO, |s, d| s + d.amount),
            applied: book
                .applies
                .iter()
                .filter(|a| a.invoice_num == invoice_num)
                .count() as i64,
        })
    }

    fn move_invoice(
        &mut self,
        _database: &str,
        invoice_num: i64,
        from: i64,
        to: i64,
        _ctx: &Ctx,
    ) -> Result<i64> {
        let book = &mut self.s.ar_correction;
        if let Some(number) = book.fail_write {
            return Err(server_error(number));
        }
        let mut moved = 0;
        for d in book
            .details
            .iter_mut()
            .filter(|d| d.invoice_num == invoice_num && d.account_no == from)
        {
            d.account_no = to;
            moved += 1;
        }
        self.owner
            .call(format!("ar_fix:move:{invoice_num}:{from}:{to}:{moved}"));
        Ok(moved)
    }
}
