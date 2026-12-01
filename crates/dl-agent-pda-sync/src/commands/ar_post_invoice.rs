//! `txn.ar_post_invoice` (RT-1558 S031): writes the A/R (city ledger) invoice of one closed cloud
//! bill tender (`app.ar_interface_postings`) into the store's AR database, the way POS WIN's
//! `mdlMain.PostARAPInvoice` does (`ARInvoicePayment`, one `ARTransactionDetail` with
//! TransactionCode 903, then the vendor `ARReCalculateBalance` refreshes the account balance), in
//! one transaction with its `dbo.Pda_ArPostLog` row. In order: the post key already logged
//! answers the logged outcome (`replayed`, nothing written again); `GlobPara ARNotPostToDB` = 1
//! logs `skipped` and writes nothing (POS WIN's own no-op); the AR database (`GlobPara
//! ARDatabase`) must be usable and the account an A/R `CLIENT` row. A reversal (`reverses`,
//! POS WIN `DeleteARInvoice` on reopen) deletes exactly the invoice the agent wrote for the
//! reversed key and recalculates the balance; when that key never landed both keys are logged
//! `voided`, so the original can no longer write if it arrives later. A refusal rolls everything
//! back and writes no log row. The vendor column lists are unverified on a real AR database: the
//! write runs only where the AR tables have the shape it fits (`ar_post_schema_unconfirmed`).

use dl_decimal::Decimal;

use super::error::Result;
use crate::util::ctx::Ctx;

/// A `dbo.Pda_ArPostLog` row as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArPostLogged {
    /// [`outcomes`].
    pub outcome: String,
    /// The A/R account (`CLIENT.ClientFolioNum`).
    pub account_no: i64,
    /// The invoice amount.
    pub amount: Decimal,
    /// The `ARInvoicePayment` row written (or deleted).
    pub invoice_payment_num: Option<i64>,
    /// The AR database the invoice went to (empty when nothing was written).
    pub database: String,
}

/// A `dbo.Pda_ArPostLog` row to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArPostLogRow<'a> {
    /// The idempotency key of the posting.
    pub post_key: &'a str,
    /// The outcome to log.
    pub logged: ArPostLogged,
    /// The post key of the posting this one reverses.
    pub reverses: Option<&'a str>,
    /// The cashier's AR reference.
    pub reference: &'a str,
    /// The command that wrote the row.
    pub command_id: dl_uuid::Uuid,
}

/// One invoice write (`PostARAPInvoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArInvoiceCall<'a> {
    /// The A/R account (`CLIENT.ClientFolioNum`).
    pub account_no: i64,
    /// The invoice amount.
    pub amount: Decimal,
    /// `RefNumber`: the check number.
    pub check_no: i64,
    /// `PostingClerkID`.
    pub clerk: &'a str,
}

/// The reads and writes of `txn.ar_post_invoice` inside the transaction of
/// [`super::SiteCommandStore::run_once`]. The AR database name is the only interpolated text
/// (checked, bracketed); every value is a parameter.
pub trait ArPostUnit {
    /// The log row of `post_key`, update-locked until commit.
    fn lock_ar_log(&mut self, post_key: &str, ctx: &Ctx) -> Result<Option<ArPostLogged>>;

    /// Writes one log row.
    fn save_ar_log(&mut self, row: &ArPostLogRow<'_>, ctx: &Ctx) -> Result<()>;

    /// `GlobPara ARNotPostToDB` is 1 for the RVC (its row first, then row 0).
    fn ar_not_posted(&mut self, rvc: i32, ctx: &Ctx) -> Result<bool>;

    /// The AR database (`GlobPara ARDatabase`); `None` when unset, not a plain name or not
    /// accessible.
    fn ar_database(&mut self, rvc: i32, ctx: &Ctx) -> Result<Option<String>>;

    /// True when `account_no` is an A/R account (`IsAR = 1`, not deleted) of `database`.
    fn ar_account_exists(&mut self, database: &str, account_no: i64, ctx: &Ctx) -> Result<bool>;

    /// True when the AR tables have the shape [`ArInvoiceCall`]'s write fits (no vendor column
    /// is guessed: an unconfirmed shape is refused).
    fn ar_schema_confirmed(&mut self, database: &str, ctx: &Ctx) -> Result<bool>;

    /// Writes the invoice; answers its `InvoicePaymentNum`.
    fn write_ar_invoice(
        &mut self,
        database: &str,
        call: &ArInvoiceCall<'_>,
        ctx: &Ctx,
    ) -> Result<i64>;

    /// Deletes the invoice `invoice_payment_num` of `account_no` (its 903 detail and its head).
    fn delete_ar_invoice(
        &mut self,
        database: &str,
        invoice_payment_num: i64,
        account_no: i64,
        ctx: &Ctx,
    ) -> Result<()>;

    /// Runs the vendor `ARReCalculateBalance` of the account.
    fn recalculate_ar_balance(&mut self, database: &str, account_no: i64, ctx: &Ctx) -> Result<()>;
}

/// The longest `PostingClerkID` written (the vendor column width is unverified).
pub const MAX_CLERK: usize = 20;

/// `PostingClerkID`: the actor, trimmed, at most [`MAX_CLERK`] characters.
pub fn clerk(actor: &str) -> String {
    actor.trim().chars().take(MAX_CLERK).collect()
}
