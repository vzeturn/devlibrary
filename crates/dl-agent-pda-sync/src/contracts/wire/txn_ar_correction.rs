//! A/R correction wire contract (RT-1772, ADR 0239): the two verbs that port POS WIN's A/R
//! corrections on an invoice already in the store's AR database (`GlobPara ARDatabase`).
//! `txn.ar_unapply` (`arunapply` / `arunapplypayment`) takes one applied payment off an
//! invoice (the `ARApply` rows linking them); `txn.ar_folio_transfer` (`arfoliotransfer`) moves
//! one invoice to another A/R account, and the same verb with `reverses` deletes one transfer
//! (`ardelete1foliotransfer`: the invoice goes back). One cloud row of `app.ar_corrections`
//! (migration 0450) is one command: `correction_key` (`arcorr:{rvc}:{correction_id}`) is the
//! agent's idempotency key in `dbo.Pda_ArCorrectionLog`, so a resend never writes twice. Same
//! shape and `Problem` messages as `Wire/TxnArCorrection.cs`.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Wire names of the verbs.
pub mod txn_ar_correction_types {
    /// Take one applied payment off an A/R invoice.
    pub const AR_UNAPPLY: &str = "txn.ar_unapply";
    /// Move one A/R invoice to another account (or move it back: delete of one transfer).
    pub const AR_FOLIO_TRANSFER: &str = "txn.ar_folio_transfer";
}

/// Keys of a correction.
pub mod txn_ar_correction_scope {
    /// `arcorr:{rvc}:{correction_id}`: the key the agent logs in `dbo.Pda_ArCorrectionLog`.
    pub fn correction_key(rvc: i32, correction_id: i64) -> String {
        format!("arcorr:{rvc}:{correction_id}")
    }

    /// Queue aggregate key: `txn:` + the correction key (one correction per aggregate).
    pub fn aggregate_key(rvc: i32, correction_id: i64) -> String {
        format!("txn:{}", correction_key(rvc, correction_id))
    }
}

/// Outcomes of an applied correction.
pub mod txn_ar_correction_outcomes {
    /// The payment's application rows were removed and the balance recalculated.
    pub const UNAPPLIED: &str = "unapplied";
    /// The invoice moved to the other account; both balances recalculated.
    pub const TRANSFERRED: &str = "transferred";
    /// A delete moved the invoice of the transfer it names back.
    pub const DELETED: &str = "deleted";
    /// Nothing was (or will be) written: the transfer was deleted before it landed.
    pub const VOIDED: &str = "voided";
}

/// Refusal reasons (`SyncCommandResult.reason`): the transaction rolled back, nothing was
/// written, the cloud marks the correction failed and never resends it by itself.
pub mod txn_ar_correction_reasons {
    /// `GlobPara ARDatabase` is unset, not a plain name, or the login has no access to it.
    pub const DATABASE_INVALID: &str = "ar_correction_database_invalid";
    /// `GlobPara ARNotPostToDB` is 1: the POS does not write the AR database.
    pub const AR_OFF: &str = "ar_correction_ar_off";
    /// An account is not an A/R account (`CLIENT`, `IsAR = 1`, not deleted).
    pub const ACCOUNT_MISSING: &str = "ar_correction_account_missing";
    /// The AR tables do not have the shape the write is known to fit: nothing is guessed.
    pub const SCHEMA_UNCONFIRMED: &str = "ar_correction_schema_unconfirmed";
    /// The vendor tables or procedure refused the write.
    pub const FAILED: &str = "ar_correction_failed";
    /// The store's figure differs from the amount the cloud sent.
    pub const AMOUNT_MISMATCH: &str = "ar_correction_amount_mismatch";
    /// The payment is not applied to the invoice on the account.
    pub const NOT_APPLIED: &str = "ar_unapply_not_applied";
    /// The invoice is not (wholly) on the account it should move from.
    pub const INVOICE_MISSING: &str = "ar_transfer_invoice_missing";
    /// A payment is applied to the invoice: unapply it first.
    pub const INVOICE_APPLIED: &str = "ar_transfer_invoice_applied";
    /// A delete names another invoice, account or amount than the transfer it takes back.
    pub const REVERSAL_MISMATCH: &str = "ar_transfer_reversal_mismatch";
}

/// Highest account number (`CLIENT.ClientFolioNum`, as `txn.ar_post_invoice`).
pub const MAX_ACCOUNT: i64 = 9_999_999_999;
/// Longest reason.
pub const MAX_REASON: usize = 200;
/// Longest actor or approver.
pub const MAX_ACTOR: usize = 100;

/// Payload of [`txn_ar_correction_types::AR_UNAPPLY`] (`TxnArUnapplyPayload`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArUnapplyPayload {
    /// The rvc.
    pub rvc: i32,
    /// The cloud row (`app.ar_corrections`).
    pub correction_id: i64,
    /// [`txn_ar_correction_scope::correction_key`] of this correction.
    pub correction_key: String,
    /// The account no.
    pub account_no: i64,
    /// `InvoicePaymentNum` of the invoice.
    pub invoice_num: i64,
    /// `InvoicePaymentNum` of the payment applied to it.
    pub payment_num: i64,
    /// The applied amount to take off (display currency, positive).
    pub amount: Decimal,
    /// The reason.
    pub reason: String,
    /// The actor.
    pub actor: String,
    /// The manager whose PIN approved it.
    pub approver: String,
}

/// Result of an applied unapply (`TxnArUnapplyResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArUnapplyResult {
    /// The correction key.
    pub correction_key: String,
    /// [`txn_ar_correction_outcomes`].
    pub outcome: String,
    /// The key was already logged: nothing was written by this run.
    pub replayed: bool,
    /// The account no.
    pub account_no: i64,
    /// The invoice num.
    pub invoice_num: i64,
    /// The payment num.
    pub payment_num: i64,
    /// The amount.
    pub amount: Decimal,
    /// Application rows removed.
    pub rows: i64,
}

/// Payload of [`txn_ar_correction_types::AR_FOLIO_TRANSFER`] (`TxnArFolioTransferPayload`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArFolioTransferPayload {
    /// The rvc.
    pub rvc: i32,
    /// The correction id.
    pub correction_id: i64,
    /// The correction key.
    pub correction_key: String,
    /// The correction key of the transfer this one deletes (`None` for a transfer).
    pub reverses: Option<String>,
    /// The account the invoice moves from (a delete carries the transfer's own accounts).
    pub from_account: i64,
    /// The to account.
    pub to_account: i64,
    /// `InvoicePaymentNum` of the invoice.
    pub invoice_num: i64,
    /// The invoice amount (display currency, positive).
    pub amount: Decimal,
    /// The reason.
    pub reason: String,
    /// The actor.
    pub actor: String,
}

/// Result of an applied transfer or delete (`TxnArFolioTransferResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArFolioTransferResult {
    /// The correction key.
    pub correction_key: String,
    /// The outcome.
    pub outcome: String,
    /// The replayed.
    pub replayed: bool,
    /// The from account.
    pub from_account: i64,
    /// The to account.
    pub to_account: i64,
    /// The invoice num.
    pub invoice_num: i64,
    /// The amount.
    pub amount: Decimal,
    /// `ARTransactionDetail` rows moved.
    pub rows: i64,
}

fn text_ok(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && utf16_len(s) <= max
}

fn amount_ok(a: &Decimal) -> bool {
    a.is_positive() && a.round(2) == *a && *a < Decimal::from(10_000_000_000_000_000_i64)
}

/// The shared head of both payloads: RVC, id and key.
fn head_problem(rvc: i32, id: i64, key: &str) -> Option<&'static str> {
    if !(1..=255).contains(&rvc) {
        return Some("Rvc must be 1..255.");
    }
    if id <= 0 {
        return Some("CorrectionId must be positive.");
    }
    if key != txn_ar_correction_scope::correction_key(rvc, id) {
        return Some("CorrectionKey must be arcorr:{Rvc}:{CorrectionId}.");
    }
    None
}

/// The shared tail: amount, reason, actor.
fn tail_problem(amount: &Decimal, reason: &str, actor: &str) -> Option<&'static str> {
    if !amount_ok(amount) {
        return Some("Amount must be positive, have at most 2 decimals and stay below 10^16.");
    }
    if !text_ok(reason, MAX_REASON) {
        return Some("Reason must hold 1..200 characters.");
    }
    if !text_ok(actor, MAX_ACTOR) {
        return Some("Actor must hold 1..100 characters.");
    }
    None
}

impl TxnArUnapplyPayload {
    /// The first shape problem (`Problem`, same order and text as .NET), `None` when
    /// well-formed.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = head_problem(self.rvc, self.correction_id, &self.correction_key) {
            return Some(p);
        }
        if !(1..=MAX_ACCOUNT).contains(&self.account_no) {
            return Some("AccountNo must be 1..9999999999.");
        }
        if self.invoice_num <= 0 {
            return Some("InvoiceNum must be positive.");
        }
        if self.payment_num <= 0 || self.payment_num == self.invoice_num {
            return Some("PaymentNum must be positive and differ from InvoiceNum.");
        }
        if let Some(p) = tail_problem(&self.amount, &self.reason, &self.actor) {
            return Some(p);
        }
        if !text_ok(&self.approver, MAX_ACTOR) {
            return Some("Approver must hold 1..100 characters.");
        }
        None
    }
}

impl TxnArFolioTransferPayload {
    /// The first shape problem (`Problem`, same order and text as .NET), `None` when
    /// well-formed.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = head_problem(self.rvc, self.correction_id, &self.correction_key) {
            return Some(p);
        }
        if let Some(r) = &self.reverses {
            let prefix = format!("arcorr:{}:", self.rvc);
            let earlier = r
                .strip_prefix(&prefix)
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<i64>().ok())
                .is_some_and(|n| {
                    n > 0
                        && n < self.correction_id
                        && r == &txn_ar_correction_scope::correction_key(self.rvc, n)
                });
            if !earlier {
                return Some("Reverses must name an earlier correction of the same RVC.");
            }
        }
        if !(1..=MAX_ACCOUNT).contains(&self.from_account) {
            return Some("FromAccount must be 1..9999999999.");
        }
        if !(1..=MAX_ACCOUNT).contains(&self.to_account) || self.to_account == self.from_account {
            return Some("ToAccount must be 1..9999999999 and differ from FromAccount.");
        }
        if self.invoice_num <= 0 {
            return Some("InvoiceNum must be positive.");
        }
        tail_problem(&self.amount, &self.reason, &self.actor)
    }
}

impl WireJson for TxnArUnapplyPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(i64::from(self.rvc));
        w.key("correction_id").int(self.correction_id);
        w.key("correction_key").string(&self.correction_key);
        w.key("account_no").int(self.account_no);
        w.key("invoice_num").int(self.invoice_num);
        w.key("payment_num").int(self.payment_num);
        w.key("amount").decimal(&self.amount);
        w.key("reason").string(&self.reason);
        w.key("actor").string(&self.actor);
        w.key("approver").string(&self.approver);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArUnapplyPayload {
            rvc: o.int("rvc")?,
            correction_id: o.int("correction_id")?,
            correction_key: o.string("correction_key")?,
            account_no: o.int("account_no")?,
            invoice_num: o.int("invoice_num")?,
            payment_num: o.int("payment_num")?,
            amount: o.decimal("amount")?,
            reason: o.string("reason")?,
            actor: o.string("actor")?,
            approver: o.string("approver")?,
        })
    }
}

impl WireJson for TxnArUnapplyResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("correction_key").string(&self.correction_key);
        w.key("outcome").string(&self.outcome);
        w.key("replayed").bool(self.replayed);
        w.key("account_no").int(self.account_no);
        w.key("invoice_num").int(self.invoice_num);
        w.key("payment_num").int(self.payment_num);
        w.key("amount").decimal(&self.amount);
        w.key("rows").int(self.rows);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArUnapplyResult {
            correction_key: o.string("correction_key")?,
            outcome: o.string("outcome")?,
            replayed: o.bool("replayed")?,
            account_no: o.int("account_no")?,
            invoice_num: o.int("invoice_num")?,
            payment_num: o.int("payment_num")?,
            amount: o.decimal("amount")?,
            rows: o.int("rows")?,
        })
    }
}

impl WireJson for TxnArFolioTransferPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(i64::from(self.rvc));
        w.key("correction_id").int(self.correction_id);
        w.key("correction_key").string(&self.correction_key);
        w.opt_str_member("reverses", self.reverses.as_deref());
        w.key("from_account").int(self.from_account);
        w.key("to_account").int(self.to_account);
        w.key("invoice_num").int(self.invoice_num);
        w.key("amount").decimal(&self.amount);
        w.key("reason").string(&self.reason);
        w.key("actor").string(&self.actor);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArFolioTransferPayload {
            rvc: o.int("rvc")?,
            correction_id: o.int("correction_id")?,
            correction_key: o.string("correction_key")?,
            reverses: o.opt_string("reverses")?,
            from_account: o.int("from_account")?,
            to_account: o.int("to_account")?,
            invoice_num: o.int("invoice_num")?,
            amount: o.decimal("amount")?,
            reason: o.string("reason")?,
            actor: o.string("actor")?,
        })
    }
}

impl WireJson for TxnArFolioTransferResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("correction_key").string(&self.correction_key);
        w.key("outcome").string(&self.outcome);
        w.key("replayed").bool(self.replayed);
        w.key("from_account").int(self.from_account);
        w.key("to_account").int(self.to_account);
        w.key("invoice_num").int(self.invoice_num);
        w.key("amount").decimal(&self.amount);
        w.key("rows").int(self.rows);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArFolioTransferResult {
            correction_key: o.string("correction_key")?,
            outcome: o.string("outcome")?,
            replayed: o.bool("replayed")?,
            from_account: o.int("from_account")?,
            to_account: o.int("to_account")?,
            invoice_num: o.int("invoice_num")?,
            amount: o.decimal("amount")?,
            rows: o.int("rows")?,
        })
    }
}
