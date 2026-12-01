//! `txn.ar_post_invoice` wire contract (RT-1558 S031): one row of the cloud's city ledger outbox
//! (`app.ar_interface_postings`, migrations 0437/0438) sent to the store agent, which writes the
//! A/R invoice into the store's AR database the way POS WIN's `mdlMain.PostARAPInvoice` does
//! (`ARInvoicePayment` + `ARTransactionDetail` 903, then `ARReCalculateBalance`). One posting is
//! one command: `post_key` (`ar:{rvc}:{check_no}:{posting_id}`) is the agent's idempotency key,
//! so a resend never writes twice; a reversal (bill reopened, POS WIN `DeleteARInvoice`) is a
//! later posting of the same check that names the posting it takes back (`reverses`). Same shape
//! and `Problem` messages as `Wire/TxnArPost.cs`.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Wire name of the verb.
pub mod txn_ar_post_types {
    /// Write one A/R invoice of a closed cloud bill (or delete it again).
    pub const AR_POST_INVOICE: &str = "txn.ar_post_invoice";
}

/// Keys of a posting.
pub mod txn_ar_post_scope {
    /// `ar:{rvc}:{check_no}:{posting_id}`: the post key the agent logs in `dbo.Pda_ArPostLog`.
    pub fn post_key(rvc: i32, check_no: i64, posting_id: i64) -> String {
        format!("ar:{rvc}:{check_no}:{posting_id}")
    }

    /// Queue aggregate key: `txn:` + the post key (one posting per aggregate).
    pub fn aggregate_key(rvc: i32, check_no: i64, posting_id: i64) -> String {
        format!("txn:{}", post_key(rvc, check_no, posting_id))
    }
}

/// Outcomes of an applied posting.
pub mod txn_ar_post_outcomes {
    /// The invoice was written and the account balance recalculated.
    pub const POSTED: &str = "posted";
    /// A reversal deleted the invoice of the posting it reverses.
    pub const DELETED: &str = "deleted";
    /// Nothing was (or will be) written: reversed before it landed, or reverses one that never
    /// landed.
    pub const VOIDED: &str = "voided";
    /// Nothing was written: `GlobPara ARNotPostToDB` is 1 (POS WIN's own no-op).
    pub const SKIPPED: &str = "skipped";
}

/// Refusal reasons (`SyncCommandResult.reason`): the transaction rolled back, nothing was
/// written, the cloud marks the posting failed and never resends it by itself.
pub mod txn_ar_post_reasons {
    /// `GlobPara ARDatabase` is unset, not a plain name, or the login has no access to it.
    pub const DATABASE_INVALID: &str = "ar_post_database_invalid";
    /// The account is not an A/R account (`CLIENT`, `IsAR = 1`, not deleted).
    pub const ACCOUNT_MISSING: &str = "ar_post_account_missing";
    /// The vendor tables or procedure refused the write.
    pub const POST_FAILED: &str = "ar_post_failed";
    /// A reversal names another account or amount than the posting it reverses.
    pub const REVERSAL_MISMATCH: &str = "ar_post_reversal_mismatch";
    /// The AR tables do not have the shape the write is known to fit (`ARInvoicePayment` with
    /// the identity `InvoicePaymentNum` and no other required column, `ARTransactionDetail`
    /// with the nine detail columns and no other required one): nothing is guessed.
    pub const SCHEMA_UNCONFIRMED: &str = "ar_post_schema_unconfirmed";
}

/// Highest account number.
pub const MAX_ACCOUNT: i64 = 9_999_999_999;
/// Longest reference.
pub const MAX_REFERENCE: usize = 50;
/// Longest actor.
pub const MAX_ACTOR: usize = 100;

/// Payload of [`txn_ar_post_types::AR_POST_INVOICE`] (`TxnArPostInvoicePayload`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArPostInvoicePayload {
    /// The outlet (RVC) the bill belongs to.
    pub rvc: i32,
    /// The cloud bill the tender sits on.
    pub check_no: i64,
    /// The cloud outbox row.
    pub posting_id: i64,
    /// [`txn_ar_post_scope::post_key`] of this posting.
    pub post_key: String,
    /// The post key of the posting this one takes back (`None` for a post).
    pub reverses: Option<String>,
    /// `CLIENT.ClientFolioNum` of the A/R account.
    pub account_no: i64,
    /// The cashier's AR reference.
    pub reference: String,
    /// Display currency, positive (a reversal carries the amount it takes back).
    pub amount: Decimal,
    /// The cloud user who closed the bill.
    pub actor: String,
}

/// Result of an applied posting (`TxnArPostInvoiceResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnArPostInvoiceResult {
    /// [`txn_ar_post_scope::post_key`] of this posting.
    pub post_key: String,
    /// [`txn_ar_post_outcomes`].
    pub outcome: String,
    /// The key was already logged: nothing was written by this run.
    pub replayed: bool,
    /// `CLIENT.ClientFolioNum` of the account.
    pub account_no: i64,
    /// The amount written, positive.
    pub amount: Decimal,
    /// The AR invoice written (or deleted); `None` when nothing was.
    pub invoice_payment_num: Option<i64>,
}

fn text_ok(s: &str, max: usize) -> bool {
    utf16_len(s) <= max
}

impl TxnArPostInvoicePayload {
    /// The first shape problem (`Problem`, same order and text as .NET), `None` when
    /// well-formed.
    pub fn problem(&self) -> Option<&'static str> {
        if !(1..=255).contains(&self.rvc) {
            return Some("Rvc must be 1..255.");
        }
        if self.check_no <= 0 {
            return Some("CheckNo must be positive.");
        }
        if self.posting_id <= 0 {
            return Some("PostingId must be positive.");
        }
        if self.post_key != txn_ar_post_scope::post_key(self.rvc, self.check_no, self.posting_id) {
            return Some("PostKey must be ar:{Rvc}:{CheckNo}:{PostingId}.");
        }
        if let Some(r) = &self.reverses {
            let prefix = format!("ar:{}:{}:", self.rvc, self.check_no);
            let earlier = r
                .strip_prefix(&prefix)
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<i64>().ok())
                .is_some_and(|n| {
                    n > 0
                        && n < self.posting_id
                        && r == &txn_ar_post_scope::post_key(self.rvc, self.check_no, n)
                });
            if !earlier {
                return Some("Reverses must name an earlier posting of the same check.");
            }
        }
        if !(1..=MAX_ACCOUNT).contains(&self.account_no) {
            return Some("AccountNo must be 1..9999999999.");
        }
        if self.reference.trim().is_empty() || !text_ok(&self.reference, MAX_REFERENCE) {
            return Some("Reference must hold 1..50 characters.");
        }
        if !self.amount.is_positive()
            || self.amount.round(2) != self.amount
            || self.amount >= Decimal::from(10_000_000_000_000_000_i64)
        {
            return Some("Amount must be positive, have at most 2 decimals and stay below 10^16.");
        }
        if self.actor.trim().is_empty() || !text_ok(&self.actor, MAX_ACTOR) {
            return Some("Actor must hold 1..100 characters.");
        }
        None
    }
}

impl WireJson for TxnArPostInvoicePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(i64::from(self.rvc));
        w.key("check_no").int(self.check_no);
        w.key("posting_id").int(self.posting_id);
        w.key("post_key").string(&self.post_key);
        w.opt_str_member("reverses", self.reverses.as_deref());
        w.key("account_no").int(self.account_no);
        w.key("reference").string(&self.reference);
        w.key("amount").decimal(&self.amount);
        w.key("actor").string(&self.actor);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArPostInvoicePayload {
            rvc: o.int("rvc")?,
            check_no: o.int("check_no")?,
            posting_id: o.int("posting_id")?,
            post_key: o.string("post_key")?,
            reverses: o.opt_string("reverses")?,
            account_no: o.int("account_no")?,
            reference: o.string("reference")?,
            amount: o.decimal("amount")?,
            actor: o.string("actor")?,
        })
    }
}

impl WireJson for TxnArPostInvoiceResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("post_key").string(&self.post_key);
        w.key("outcome").string(&self.outcome);
        w.key("replayed").bool(self.replayed);
        w.key("account_no").int(self.account_no);
        w.key("amount").decimal(&self.amount);
        w.opt_int_member("invoice_payment_num", self.invoice_payment_num);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnArPostInvoiceResult {
            post_key: o.string("post_key")?,
            outcome: o.string("outcome")?,
            replayed: o.bool("replayed")?,
            account_no: o.int("account_no")?,
            amount: o.decimal("amount")?,
            invoice_payment_num: o.opt_int("invoice_payment_num")?,
        })
    }
}
