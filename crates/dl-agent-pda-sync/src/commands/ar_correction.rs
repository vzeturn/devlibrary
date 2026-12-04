//! The A/R corrections (RT-1772, ADR 0239), POS WIN's `arunapply` / `arunapplypayment`,
//! `arfoliotransfer` and `ardelete1foliotransfer`, on the store's AR database (`GlobPara
//! ARDatabase`, as `txn.ar_post_invoice`), each in one transaction with its
//! `dbo.Pda_ArCorrectionLog` row (script 280). In order: a key already logged answers the logged
//! outcome (`replayed`, nothing written again); `GlobPara ARNotPostToDB` = 1 is refused (the POS
//! does not write that database); the AR database must be usable, every account an A/R
//! `CLIENT` row and the AR tables of the shape the writes fit (`ar_correction_schema_unconfirmed`,
//! nothing is guessed). `txn.ar_unapply` removes the `ARApply` rows of one payment on one invoice
//! (their sum must be the amount sent) and recalculates the balance. `txn.ar_folio_transfer`
//! moves every `ARTransactionDetail` row of one invoice from one account to the other (the
//! invoice wholly on the first, its sum the amount sent, no payment applied to it) and
//! recalculates both balances; with `reverses` it moves the invoice of that transfer back, or,
//! when the transfer never landed, logs both keys `voided` so the late transfer writes nothing.
//! A refusal rolls everything back and writes no log row. The vendor `ARApply` columns are
//! ASSUMED (no POS WIN source or AR schema in the repo): unverified on a real AR database.

use dl_decimal::Decimal;

use super::error::Result;
use crate::util::ctx::Ctx;

/// `Kind` of an unapply log row.
pub const KIND_UNAPPLY: &str = "unapply";
/// `Kind` of a transfer (and of its delete) log row.
pub const KIND_TRANSFER: &str = "transfer";

/// A `dbo.Pda_ArCorrectionLog` row as read back or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArCorrectionLogged {
    /// [`KIND_UNAPPLY`] or [`KIND_TRANSFER`].
    pub kind: String,
    /// [`outcomes`].
    pub outcome: String,
    /// The account (a transfer: the account it moves from).
    pub account_no: i64,
    /// A transfer: the account it moves to.
    pub to_account_no: Option<i64>,
    /// The invoice num.
    pub invoice_num: i64,
    /// An unapply: the payment.
    pub payment_num: Option<i64>,
    /// The amount.
    pub amount: Decimal,
    /// Vendor rows removed or moved.
    pub rows: i64,
    /// The AR database written (empty when nothing was).
    pub database: String,
}

/// One `dbo.Pda_ArCorrectionLog` row to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArCorrectionLogRow<'a> {
    /// The key.
    pub key: &'a str,
    /// The logged.
    pub logged: ArCorrectionLogged,
    /// The reverses.
    pub reverses: Option<&'a str>,
    /// The reason.
    pub reason: &'a str,
    /// The actor.
    pub actor: &'a str,
    /// The approver.
    pub approver: Option<&'a str>,
    /// The command id.
    pub command_id: dl_uuid::Uuid,
}

/// The `ARApply` rows of one payment on one invoice of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArApplication {
    /// The rows.
    pub rows: i64,
    /// The amount.
    pub amount: Decimal,
}

/// Where the `ARTransactionDetail` rows of one invoice are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArInvoiceHolding {
    /// Every detail row of the invoice.
    pub rows: i64,
    /// Those on the account asked about.
    pub on_account: i64,
    /// Their `TransactionAmount` sum on that account.
    pub amount: Decimal,
    /// `ARApply` rows naming the invoice.
    pub applied: i64,
}

/// The reads and writes of the corrections inside the transaction of
/// [`super::SiteCommandStore::run_once`]; the AR database, account check and balance refresh
/// are [`super::ar_post_invoice::ArPostUnit`]'s. The AR database name is the only interpolated
/// text (checked, bracketed); every value is a parameter.
pub trait ArCorrectionUnit {
    /// The log row of `key`, update-locked until commit.
    fn lock_correction_log(&mut self, key: &str, ctx: &Ctx) -> Result<Option<ArCorrectionLogged>>;

    /// Writes one log row.
    fn save_correction_log(&mut self, row: &ArCorrectionLogRow<'_>, ctx: &Ctx) -> Result<()>;

    /// True when `ARApply`, `ARTransactionDetail` and `ARInvoicePayment` have the shape the
    /// writes fit.
    fn correction_schema_confirmed(&mut self, database: &str, ctx: &Ctx) -> Result<bool>;

    /// The application rows of `payment_num` on `invoice_num` of `account_no`, update-locked.
    fn lock_application(
        &mut self,
        database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        ctx: &Ctx,
    ) -> Result<ArApplication>;

    /// Deletes those application rows; answers how many went.
    fn delete_application(
        &mut self,
        database: &str,
        account_no: i64,
        invoice_num: i64,
        payment_num: i64,
        ctx: &Ctx,
    ) -> Result<i64>;

    /// The detail rows of `invoice_num` (on `account_no`), update-locked.
    fn lock_invoice(
        &mut self,
        database: &str,
        invoice_num: i64,
        account_no: i64,
        ctx: &Ctx,
    ) -> Result<ArInvoiceHolding>;

    /// Moves the detail rows of `invoice_num` from `from` to `to`; answers how many moved.
    fn move_invoice(
        &mut self,
        database: &str,
        invoice_num: i64,
        from: i64,
        to: i64,
        ctx: &Ctx,
    ) -> Result<i64>;
}
