//! The in-memory `txn.ar_post_invoice` unit (RT-1558 S031): the `dbo.Pda_ArPostLog` rows and an
//! AR database (`GlobPara` switches, A/R accounts, invoices with their balance refreshes). Kept
//! in the state so a rollback restores it with the draft.

use std::collections::{BTreeMap, HashMap, HashSet};

use dl_agent_pda_sync::commands::{
    ArInvoiceCall, ArPostLogRow, ArPostLogged, ArPostUnit, CommandError, Result,
};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;

use super::Unit;

/// One `ARInvoicePayment` + 903 `ARTransactionDetail` written by the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeArInvoice {
    pub database: String,
    pub account_no: i64,
    pub amount: Decimal,
    pub check_no: i64,
    pub clerk: String,
}

/// One `dbo.Pda_ArPostLog` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeArPostLog {
    pub logged: ArPostLogged,
    pub reverses: Option<String>,
    pub reference: String,
}

/// The fake's AR database.
#[derive(Debug, Clone)]
pub struct ArPostBook {
    /// `GlobPara ARDatabase` once checked (`None` = unset or unusable).
    pub database: Option<String>,
    /// `GlobPara ARNotPostToDB` = 1.
    pub not_posted: bool,
    /// A/R `CLIENT` rows.
    pub accounts: HashSet<i64>,
    /// Invoices by `InvoicePaymentNum`.
    pub invoices: BTreeMap<i64, FakeArInvoice>,
    pub next_invoice: i64,
    /// `ARReCalculateBalance` calls, by account.
    pub recalculated: Vec<i64>,
    /// `dbo.Pda_ArPostLog` by post key.
    pub log: HashMap<String, FakeArPostLog>,
    /// The AR tables have the shape the write fits.
    pub schema_confirmed: bool,
    /// The vendor write raises this SQL error number.
    pub fail_write: Option<i32>,
}

impl Default for ArPostBook {
    fn default() -> Self {
        ArPostBook {
            database: Some("SMILE_BO".into()),
            not_posted: false,
            accounts: HashSet::new(),
            invoices: BTreeMap::new(),
            next_invoice: 501,
            recalculated: Vec::new(),
            log: HashMap::new(),
            fail_write: None,
            schema_confirmed: true,
        }
    }
}

impl ArPostBook {
    /// The balance the vendor recalculation would book: the sum of the account's invoices.
    pub fn balance(&self, account_no: i64) -> Decimal {
        self.invoices
            .values()
            .filter(|i| i.account_no == account_no)
            .fold(Decimal::ZERO, |a, i| a + i.amount)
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
            procedure: "ARReCalculateBalance".into(),
            line: 1,
        },
        Vec::new(),
    )
}

impl ArPostUnit for Unit<'_> {
    fn lock_ar_log(&mut self, post_key: &str, _ctx: &Ctx) -> Result<Option<ArPostLogged>> {
        self.owner.call(format!("ar_post:lock:{post_key}"));
        Ok(self.s.ar_post.log.get(post_key).map(|l| l.logged.clone()))
    }

    fn save_ar_log(&mut self, row: &ArPostLogRow<'_>, _ctx: &Ctx) -> Result<()> {
        self.owner.call(format!(
            "ar_post:log:{}:{}",
            row.post_key, row.logged.outcome
        ));
        if self.s.ar_post.log.contains_key(row.post_key) {
            return Err(server_error(2627));
        }
        self.s.ar_post.log.insert(
            row.post_key.to_owned(),
            FakeArPostLog {
                logged: row.logged.clone(),
                reverses: row.reverses.map(str::to_owned),
                reference: row.reference.to_owned(),
            },
        );
        Ok(())
    }

    fn ar_not_posted(&mut self, _rvc: i32, _ctx: &Ctx) -> Result<bool> {
        Ok(self.s.ar_post.not_posted)
    }

    fn ar_database(&mut self, _rvc: i32, _ctx: &Ctx) -> Result<Option<String>> {
        Ok(self.s.ar_post.database.clone())
    }

    fn ar_account_exists(&mut self, _database: &str, account_no: i64, _ctx: &Ctx) -> Result<bool> {
        Ok(self.s.ar_post.accounts.contains(&account_no))
    }

    fn ar_schema_confirmed(&mut self, _database: &str, _ctx: &Ctx) -> Result<bool> {
        Ok(self.s.ar_post.schema_confirmed)
    }

    fn write_ar_invoice(
        &mut self,
        database: &str,
        call: &ArInvoiceCall<'_>,
        _ctx: &Ctx,
    ) -> Result<i64> {
        let book = &mut self.s.ar_post;
        if let Some(number) = book.fail_write {
            return Err(server_error(number));
        }
        let n = book.next_invoice;
        book.next_invoice += 1;
        book.invoices.insert(
            n,
            FakeArInvoice {
                database: database.to_owned(),
                account_no: call.account_no,
                amount: call.amount,
                check_no: call.check_no,
                clerk: call.clerk.to_owned(),
            },
        );
        self.owner
            .call(format!("ar_post:write:{n}:{}", call.amount));
        Ok(n)
    }

    fn delete_ar_invoice(
        &mut self,
        _database: &str,
        invoice_payment_num: i64,
        account_no: i64,
        _ctx: &Ctx,
    ) -> Result<()> {
        let book = &mut self.s.ar_post;
        if book
            .invoices
            .get(&invoice_payment_num)
            .is_some_and(|i| i.account_no == account_no)
        {
            book.invoices.remove(&invoice_payment_num);
        }
        self.owner
            .call(format!("ar_post:delete:{invoice_payment_num}"));
        Ok(())
    }

    fn recalculate_ar_balance(
        &mut self,
        _database: &str,
        account_no: i64,
        _ctx: &Ctx,
    ) -> Result<()> {
        self.s.ar_post.recalculated.push(account_no);
        Ok(())
    }
}
