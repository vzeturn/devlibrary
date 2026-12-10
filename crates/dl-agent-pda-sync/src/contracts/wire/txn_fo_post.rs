//! `txn.fo_post_batch` wire contract (RT-1558 S027, ADR 0217): the cloud's Front Office
//! breakdown of one closed bill (`app.fo_interface_postings`, ADR 0203), sent to the store
//! agent that posts it to SMILE_FO through the vendor `PostInterfaceTransactionToFolio` the way
//! the site_sync PostToSmile port does (ADR 0179). One batch is one command: `post_key`
//! (`fo:{rvc}:{check_no}:{batch_no}`) is the agent's idempotency key, so a resend never posts
//! twice; a reversal (bill reopened) is a later batch of the same check that names the batch it
//! reverses (`reverses`) and carries its lines negated. Same shape and `Problem` messages as
//! `Wire/TxnFoPost.cs`.

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Wire name of the verb.
pub mod txn_fo_post_types {
    /// Post one Front Office batch of a closed cloud bill (or its reversal).
    pub const FO_POST_BATCH: &str = "txn.fo_post_batch";
}

/// Keys of a batch.
pub mod txn_fo_post_scope {
    /// `fo:{rvc}:{check_no}:{batch_no}`: the post key the agent logs in `dbo.Pda_FoPostLog`.
    pub fn post_key(rvc: i32, check_no: i64, batch_no: i32) -> String {
        format!("fo:{rvc}:{check_no}:{batch_no}")
    }

    /// Queue aggregate key: `txn:` + the post key (one batch per aggregate, so a refused
    /// batch never holds another one).
    pub fn aggregate_key(rvc: i32, check_no: i64, batch_no: i32) -> String {
        format!("txn:{}", post_key(rvc, check_no, batch_no))
    }
}

/// Outcomes of an applied batch.
pub mod txn_fo_post_outcomes {
    /// Every line went through the vendor procedure.
    pub const POSTED: &str = "posted";
    /// Nothing was (or will be) posted: the batch was reversed before it landed, or it is a
    /// reversal of a batch that never landed.
    pub const VOIDED: &str = "voided";
}

/// Refusal reasons (`SyncCommandResult.reason`): the transaction rolled back, nothing was
/// written, the cloud shows the batch held / failed and never resends it by itself.
pub mod txn_fo_post_reasons {
    /// Prefix of the reasons of the `MM_PosFolioPostGuard` guards (the cloud's `held`).
    pub const HELD_PREFIX: &str = "fo_post_held_";
    /// The folio does not exist or is not in house (`FolioStatus` not 2 / 6).
    pub const HELD_FOLIO_CLOSED: &str = "fo_post_held_folio_closed";
    /// The folio's `NoPostFlag` is set.
    pub const HELD_NO_POST: &str = "fo_post_held_no_post";
    /// The 'A' balance plus the batch is over the folio's `CreditLimit`.
    pub const HELD_CREDIT_LIMIT: &str = "fo_post_held_credit_limit";
    /// The RVC's `Para InterfaceType` is not 1 or its `InterfaceDB` is blank.
    pub const INTERFACE_OFF: &str = "fo_post_interface_off";
    /// `InterfaceDB` is not a plain name or the login has no access to it.
    pub const INTERFACE_UNREACHABLE: &str = "fo_post_interface_unreachable";
    /// The offset plus the lines rounded to the base currency's `NoOfDec` is not 0
    /// ("Unbalance Interface!").
    pub const UNBALANCED: &str = "fo_post_unbalanced";
    /// `HotelParameter.HotelDate` is not set.
    pub const HOTEL_DATE_MISSING: &str = "fo_post_hotel_date_missing";
    /// The vendor procedure raised an error of its own (or a constraint refused the row).
    pub const POST_FAILED: &str = "fo_post_failed";
    /// A reversal's lines are not the negation of the batch it reverses (count or total).
    pub const REVERSAL_MISMATCH: &str = "fo_post_reversal_mismatch";

    /// True for a guard reason (the cloud's `held` state).
    pub fn is_held(reason: &str) -> bool {
        reason.starts_with(HELD_PREFIX)
    }
}

/// One `PostInterfaceTransactionToFolio` call (`TxnFoPostLine`), the columns of
/// `app.fo_interface_postings` in the PostToSmile parameter order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnFoPostLine {
    /// `@TransactionCode` (Link / 100).
    pub trn_code: i32,
    /// `@TransactionSubCode` (Link % 100).
    pub trn_sub_code: i32,
    /// `@RefNumber`.
    pub ref_number: String,
    /// `@TransactionAmount`.
    pub amount: Decimal,
    /// `@SubAmount`.
    pub sub_amount: Decimal,
    /// `@TaxAmount`.
    pub tax_amount: Decimal,
    /// `@TaxCode`.
    pub tax_code: String,
    /// `@ServiceAmount`.
    pub service_amount: Decimal,
    /// `@ServiceChargeCode`.
    pub service_code: String,
    /// `@Count`.
    pub count: i32,
    /// `@MealPeriodNumber`.
    pub meal_period: i32,
    /// `@Comment`.
    pub comment: String,
    /// `@OriginAmount`.
    pub origin_amount: Decimal,
    /// `@OriginCurrency`.
    pub origin_currency: String,
    /// `@RptExRate`.
    pub ex_rate: Decimal,
    /// `@StsCode1` .. `@StsCode8` (8 = the RVC).
    pub sts_codes: Vec<String>,
    /// `@STaxAmount` (NULL on a link line).
    pub stax_amount: Option<Decimal>,
    /// `@STaxCode`.
    pub stax_code: String,
}

/// Payload of [`txn_fo_post_types::FO_POST_BATCH`] (`TxnFoPostBatchPayload`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnFoPostBatchPayload {
    /// The outlet (RVC) the bill belongs to.
    pub rvc: i32,
    /// The cloud bill the batch belongs to.
    pub check_no: i64,
    /// 1, 2, ... per check: a re-close or a reversal is a new batch.
    pub batch_no: i32,
    /// [`txn_fo_post_scope::post_key`] of this batch.
    pub post_key: String,
    /// The post key of the batch this one reverses (`None` for a post).
    pub reverses: Option<String>,
    /// The folio the lines post to.
    pub folio_num: i64,
    /// The folio balance code the lines go to.
    pub balance_code: String,
    /// The bill's own run (`-Σ amount`): the batch must balance to 0.
    pub offset: Decimal,
    /// The lines posted, in order.
    pub lines: Vec<TxnFoPostLine>,
    /// The cloud user who closed the bill.
    pub actor: String,
}

/// Result of an applied batch (`TxnFoPostBatchResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxnFoPostBatchResult {
    /// The post key of the batch.
    pub post_key: String,
    /// [`txn_fo_post_outcomes`].
    pub outcome: String,
    /// The key was already logged: nothing was posted by this run.
    pub replayed: bool,
    /// The folio posted to.
    pub folio_num: i64,
    /// The balance code the lines went to ('A' when the batch's is unknown).
    pub balance_code: String,
    /// Lines posted (0 when nothing was).
    pub lines: i32,
    /// Sum of the posted amounts.
    pub total: Decimal,
}

/// Number of `@StsCode` parameters.
pub const STS_CODES: usize = 8;
/// Most lines of one batch.
pub const MAX_LINES: usize = 200;
/// Highest folio number `CONVERT(VARCHAR(10), ...)` holds.
pub const MAX_FOLIO: i64 = 9_999_999_999;

fn money_ok(d: Decimal, dp: u32, limit: i64) -> bool {
    d.round(dp) == d && d.abs() < Decimal::from(limit)
}

/// An optional decimal member (kept private: the shared `json` helpers have no decimal one).
fn opt_decimal_member(w: &mut Writer, name: &str, v: Option<&Decimal>) {
    if let Some(d) = v {
        w.key(name).decimal(d);
    }
}

fn opt_decimal(o: &Obj<'_>, snake: &str) -> Result<Option<Decimal>, ReadError> {
    match o.get_non_null(snake) {
        None => Ok(None),
        Some(v) => crate::util::stj::read_decimal(v, o.options(), &o.path_of(snake)).map(Some),
    }
}

fn text_ok(s: &str, max: usize) -> bool {
    utf16_len(s) <= max
}

impl TxnFoPostLine {
    /// The first shape problem of the line (`Problem`), `None` when well-formed.
    pub fn problem(&self) -> Option<&'static str> {
        const MONEY: i64 = 10_000_000_000_000_000;
        if self.trn_code <= 0 {
            return Some("TrnCode must be positive.");
        }
        if !(0..=99).contains(&self.trn_sub_code) {
            return Some("TrnSubCode must be 0..99.");
        }
        if !text_ok(&self.ref_number, 30) {
            return Some("RefNumber must be at most 30 characters.");
        }
        let amounts = [
            self.amount,
            self.sub_amount,
            self.tax_amount,
            self.service_amount,
        ];
        if amounts.iter().any(|a| !money_ok(*a, 2, MONEY))
            || self.stax_amount.is_some_and(|a| !money_ok(a, 2, MONEY))
        {
            return Some("Amounts must have at most 2 decimals and stay below 10^16.");
        }
        if !text_ok(&self.tax_code, 10)
            || !text_ok(&self.service_code, 10)
            || !text_ok(&self.stax_code, 10)
        {
            return Some("Tax and service codes must be at most 10 characters.");
        }
        if !(-99_999..=99_999).contains(&self.count) {
            return Some("Count must be -99999..99999.");
        }
        if !(0..=99).contains(&self.meal_period) {
            return Some("MealPeriod must be 0..99.");
        }
        if !text_ok(&self.comment, 200) {
            return Some("Comment must be at most 200 characters.");
        }
        if !money_ok(self.origin_amount, 9, 1_000_000_000) {
            return Some("OriginAmount must have at most 9 decimals and stay below 10^9.");
        }
        if !text_ok(&self.origin_currency, 20) {
            return Some("OriginCurrency must be at most 20 characters.");
        }
        if !money_ok(self.ex_rate, 16, 1_000_000_000_000) {
            return Some("ExRate must have at most 16 decimals and stay below 10^12.");
        }
        if self.sts_codes.len() != STS_CODES || self.sts_codes.iter().any(|s| !text_ok(s, 20)) {
            return Some("StsCodes must hold 8 codes of at most 20 characters.");
        }
        None
    }

    /// The line negated as the FO void does (money and count), for a reversal batch.
    pub fn negated(&self) -> TxnFoPostLine {
        TxnFoPostLine {
            amount: -self.amount,
            sub_amount: -self.sub_amount,
            tax_amount: -self.tax_amount,
            service_amount: -self.service_amount,
            count: -self.count,
            origin_amount: -self.origin_amount,
            stax_amount: self.stax_amount.map(|a| -a),
            ..self.clone()
        }
    }
}

impl TxnFoPostBatchPayload {
    /// Sum of the line amounts.
    pub fn total(&self) -> Decimal {
        self.lines.iter().fold(Decimal::ZERO, |a, l| a + l.amount)
    }

    /// The first shape problem (`Problem`, same order and text as .NET), `None` when
    /// well-formed.
    pub fn problem(&self) -> Option<String> {
        if !(1..=255).contains(&self.rvc) {
            return Some("Rvc must be 1..255.".into());
        }
        if self.check_no <= 0 {
            return Some("CheckNo must be positive.".into());
        }
        if self.batch_no <= 0 {
            return Some("BatchNo must be positive.".into());
        }
        if self.post_key != txn_fo_post_scope::post_key(self.rvc, self.check_no, self.batch_no) {
            return Some("PostKey must be fo:{Rvc}:{CheckNo}:{BatchNo}.".into());
        }
        if let Some(r) = &self.reverses {
            let prefix = format!("fo:{}:{}:", self.rvc, self.check_no);
            let earlier = r
                .strip_prefix(&prefix)
                .and_then(|n| n.parse::<i32>().ok())
                .is_some_and(|n| {
                    n > 0
                        && n < self.batch_no
                        && r == &txn_fo_post_scope::post_key(self.rvc, self.check_no, n)
                });
            if !earlier {
                return Some("Reverses must name an earlier batch of the same check.".into());
            }
        }
        if !(1..=MAX_FOLIO).contains(&self.folio_num) {
            return Some("FolioNum must be 1..9999999999.".into());
        }
        if !text_ok(&self.balance_code, 10) {
            return Some("BalanceCode must be at most 10 characters.".into());
        }
        if self.lines.is_empty() || self.lines.len() > MAX_LINES {
            return Some("Lines must hold 1..200 postings.".into());
        }
        for (i, l) in self.lines.iter().enumerate() {
            if let Some(p) = l.problem() {
                return Some(format!("Line {}: {p}", i + 1));
            }
        }
        if !money_ok(self.offset, 2, 10_000_000_000_000_000) {
            return Some("Offset is out of range.".into());
        }
        if self.actor.trim().is_empty() {
            return Some("Actor is required.".into());
        }
        None
    }
}

impl WireJson for TxnFoPostLine {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("trn_code").int(i64::from(self.trn_code));
        w.key("trn_sub_code").int(i64::from(self.trn_sub_code));
        w.key("ref_number").string(&self.ref_number);
        w.key("amount").decimal(&self.amount);
        w.key("sub_amount").decimal(&self.sub_amount);
        w.key("tax_amount").decimal(&self.tax_amount);
        w.key("tax_code").string(&self.tax_code);
        w.key("service_amount").decimal(&self.service_amount);
        w.key("service_code").string(&self.service_code);
        w.key("count").int(i64::from(self.count));
        w.key("meal_period").int(i64::from(self.meal_period));
        w.key("comment").string(&self.comment);
        w.key("origin_amount").decimal(&self.origin_amount);
        w.key("origin_currency").string(&self.origin_currency);
        w.key("ex_rate").decimal(&self.ex_rate);
        w.key("sts_codes");
        json::write_strings(w, &self.sts_codes);
        opt_decimal_member(w, "stax_amount", self.stax_amount.as_ref());
        w.key("stax_code").string(&self.stax_code);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnFoPostLine {
            trn_code: o.int("trn_code")?,
            trn_sub_code: o.int("trn_sub_code")?,
            ref_number: o.string("ref_number")?,
            amount: o.decimal("amount")?,
            sub_amount: o.decimal("sub_amount")?,
            tax_amount: o.decimal("tax_amount")?,
            tax_code: o.string("tax_code")?,
            service_amount: o.decimal("service_amount")?,
            service_code: o.string("service_code")?,
            count: o.int("count")?,
            meal_period: o.int("meal_period")?,
            comment: o.string("comment")?,
            origin_amount: o.decimal("origin_amount")?,
            origin_currency: o.string("origin_currency")?,
            ex_rate: o.decimal("ex_rate")?,
            sts_codes: o.list("sts_codes", json::string_item)?,
            stax_amount: opt_decimal(&o, "stax_amount")?,
            stax_code: o.string("stax_code")?,
        })
    }
}

impl WireJson for TxnFoPostBatchPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(i64::from(self.rvc));
        w.key("check_no").int(self.check_no);
        w.key("batch_no").int(i64::from(self.batch_no));
        w.key("post_key").string(&self.post_key);
        w.opt_str_member("reverses", self.reverses.as_deref());
        w.key("folio_num").int(self.folio_num);
        w.key("balance_code").string(&self.balance_code);
        w.key("offset").decimal(&self.offset);
        w.key("lines");
        json::write_items(w, &self.lines);
        w.key("actor").string(&self.actor);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnFoPostBatchPayload {
            rvc: o.int("rvc")?,
            check_no: o.int("check_no")?,
            batch_no: o.int("batch_no")?,
            post_key: o.string("post_key")?,
            reverses: o.opt_string("reverses")?,
            folio_num: o.int("folio_num")?,
            balance_code: o.string("balance_code")?,
            offset: o.decimal("offset")?,
            lines: o.list("lines", |v, opts, path| match Obj::of(v, opts, path)? {
                None => Ok(TxnFoPostLine::default()),
                Some(l) => TxnFoPostLine::read_json(l),
            })?,
            actor: o.string("actor")?,
        })
    }
}

impl WireJson for TxnFoPostBatchResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("post_key").string(&self.post_key);
        w.key("outcome").string(&self.outcome);
        w.key("replayed").bool(self.replayed);
        w.key("folio_num").int(self.folio_num);
        w.key("balance_code").string(&self.balance_code);
        w.key("lines").int(i64::from(self.lines));
        w.key("total").decimal(&self.total);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TxnFoPostBatchResult {
            post_key: o.string("post_key")?,
            outcome: o.string("outcome")?,
            replayed: o.bool("replayed")?,
            folio_num: o.int("folio_num")?,
            balance_code: o.string("balance_code")?,
            lines: o.int("lines")?,
            total: o.decimal("total")?,
        })
    }
}
