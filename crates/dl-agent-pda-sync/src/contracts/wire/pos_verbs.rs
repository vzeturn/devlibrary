//! The POS WIN verbs of RT-2107 beyond the FOC settle: gift card tender, foreign currency tender, deposit settle and
//! the member points balance read (specs in docs/pos-win-verbs). Verb names live in [`super::money_command_types`].

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Rejection reasons of these verbs (snake_case in `last_error`), on top of the money and money card reasons.
pub mod pos_verb_reasons {
    /// `order.tender_deposit`: the amount is above what the check still owes (RT-3816).
    pub const AMOUNT_EXCEEDS_DUE: &str = "amount_exceeds_due";
    /// The card has no balance left.
    pub const GIFTCARD_NO_BALANCE: &str = "giftcard_no_balance";
    /// The amount is above the card balance.
    pub const GIFTCARD_INSUFFICIENT: &str = "giftcard_insufficient";
    /// The amount is above what the check still owes.
    pub const GIFTCARD_OVER_DUE: &str = "giftcard_over_due";
    /// A `ROOM` card is a room charge, not a gift card tender.
    pub const GIFTCARD_IS_ROOM: &str = "giftcard_is_room";
    /// The currency is not a `dbo.CurrencyDef` row (or is the base currency).
    pub const CURRENCY_UNKNOWN: &str = "currency_unknown";
    /// Base cash plus the foreign amount in base minus the change is not the amount paid.
    pub const TENDER_UNBALANCED: &str = "tender_unbalanced";
    /// The amount paid is above what the check still owes.
    pub const TENDER_OVER_DUE: &str = "tender_over_due";
    /// The card is under its limit once the deposit is taken (POS WIN "card under limit").
    pub const CARD_UNDER_LIMIT: &str = "card_under_limit";
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

const MAX_CASHIER: usize = 10;
const MAX_MONEY: i64 = 9_999_999_999;

fn header_problem(rvc_no: i32, check_no: i64, cashier: &str) -> Option<&'static str> {
    if rvc_no <= 0 {
        return Some("rvc_no must be positive");
    }
    if check_no <= 0 {
        return Some("check_no must be positive");
    }
    if blank(cashier) || utf16_len(cashier) > MAX_CASHIER {
        return Some("cashier must be 1..10 characters");
    }
    None
}

fn card_problem(card_id: &str) -> Option<&'static str> {
    if blank(card_id) || utf16_len(card_id) > 30 {
        return Some("card_id must be 1..30 characters");
    }
    None
}

fn in_range(d: Decimal) -> bool {
    d >= Decimal::ZERO && d <= Decimal::from(MAX_MONEY)
}

/// Payload of `order.giftcard_tender`: `amount` (base currency, positive) is drawn from the card onto the check.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderGiftcardTenderPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// Card number (`MoneyCardAccount.CardID`).
    pub card_id: String,
    /// Amount taken from the card, base currency.
    pub amount: Decimal,
    /// Line label; empty uses the GlobPara `MCardName`.
    pub note: Option<String>,
}

impl OrderGiftcardTenderPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = header_problem(self.rvc_no, self.check_no, &self.cashier) {
            return Some(p);
        }
        if let Some(p) = card_problem(&self.card_id) {
            return Some(p);
        }
        if self.amount <= Decimal::ZERO || !in_range(self.amount) {
            return Some("amount must be in (0, 9999999999]");
        }
        if self.note.as_deref().is_some_and(|n| utf16_len(n) > 40) {
            return Some("note must be at most 40 characters");
        }
        None
    }
}

impl WireJson for OrderGiftcardTenderPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("card_id").string(&self.card_id);
        w.key("amount").decimal(&self.amount);
        json::opt_str(w, "note", &self.note);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderGiftcardTenderPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            card_id: o.string("card_id")?,
            amount: o.decimal("amount")?,
            note: o.opt_string("note")?,
        })
    }
}

/// Payload of `order.tender_giftcard` (RT-3818, the cloud's name of the gift card tender): `amount` (base currency,
/// positive) is drawn from the card onto the check; `reference` is the line label (`order.giftcard_tender`'s `note`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTenderGiftcardPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// Card number (`MoneyCardAccount.CardID`).
    pub card_id: String,
    /// Amount taken from the card, base currency.
    pub amount: Decimal,
    /// Free label of the tender line.
    pub reference: Option<String>,
}

impl OrderTenderGiftcardPayload {
    /// The same tender as an `order.giftcard_tender` payload.
    pub fn to_giftcard_tender(&self) -> OrderGiftcardTenderPayload {
        OrderGiftcardTenderPayload {
            rvc_no: self.rvc_no,
            check_no: self.check_no,
            cashier: self.cashier.clone(),
            card_id: self.card_id.clone(),
            amount: self.amount,
            note: self.reference.clone(),
        }
    }

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.reference.as_deref().is_some_and(|n| utf16_len(n) > 40) {
            return Some("reference must be at most 40 characters");
        }
        self.to_giftcard_tender().problem()
    }
}

impl WireJson for OrderTenderGiftcardPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("card_id").string(&self.card_id);
        w.key("amount").decimal(&self.amount);
        json::opt_str(w, "reference", &self.reference);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTenderGiftcardPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            card_id: o.string("card_id")?,
            amount: o.decimal("amount")?,
            reference: o.opt_string("reference")?,
        })
    }
}

/// Payload of `order.tender_deposit` (RT-3816): a deposit tender of `amount` (base currency, positive) on the check. The
/// deposit PaymentMode is found by the store (PMode 'DEPOSIT', else PNo 31); `trn_code` / `trn_sub` are the cloud's
/// settlement code when it sends one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTenderDepositPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// Amount tendered, base currency.
    pub amount: Decimal,
    /// Payment info on the check header (at most 50 characters).
    pub reference: Option<String>,
    /// The cloud's settlement code (`TransactionCode.TrnType >= 100`); absent uses `PaymentMode.TrnCode`.
    pub trn_code: Option<i32>,
    /// The cloud's settlement sub code.
    pub trn_sub: Option<i32>,
}

impl OrderTenderDepositPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = header_problem(self.rvc_no, self.check_no, &self.cashier) {
            return Some(p);
        }
        if self.amount <= Decimal::ZERO || !in_range(self.amount) {
            return Some("amount must be in (0, 9999999999]");
        }
        if self.reference.as_deref().is_some_and(|n| utf16_len(n) > 50) {
            return Some("reference must be at most 50 characters");
        }
        if self.trn_code.is_some_and(|c| c <= 0) || self.trn_sub.is_some_and(|c| c < 0) {
            return Some("trn_code must be positive and trn_sub not negative");
        }
        None
    }
}

impl WireJson for OrderTenderDepositPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("amount").decimal(&self.amount);
        json::opt_str(w, "reference", &self.reference);
        if let Some(c) = self.trn_code {
            w.key("trn_code").int(c.into());
        }
        if let Some(c) = self.trn_sub {
            w.key("trn_sub").int(c.into());
        }
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTenderDepositPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            amount: o.decimal("amount")?,
            reference: o.opt_string("reference")?,
            trn_code: o.opt_int("trn_code")?,
            trn_sub: o.opt_int("trn_sub")?,
        })
    }
}

/// Payload of `order.currency_tender`: one cash settlement with base cash and one foreign currency
/// (`pay_base = base_cash + foreign_base - change_base`, all in the base currency except `foreign_amount`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCurrencyTenderPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// What the check is paid with, base currency.
    pub pay_base: Decimal,
    /// Base currency cash handed over.
    pub base_cash: Decimal,
    /// The foreign currency (`CurrencyDef.CrCode`, above 1).
    pub cr_code: i32,
    /// Foreign cash handed over, in that currency.
    pub foreign_amount: Decimal,
    /// The foreign cash in base currency.
    pub foreign_base: Decimal,
    /// Change given back in base currency.
    pub change_base: Decimal,
    /// RT-3820, not on the wire (only `order.tender_foreign` sets it): a foreign amount worth more than the amount
    /// due settles the bill, the excess is written as the base change (as POS WIN's foreign payment form).
    pub cap_to_due: bool,
}

impl OrderCurrencyTenderPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = header_problem(self.rvc_no, self.check_no, &self.cashier) {
            return Some(p);
        }
        if self.pay_base <= Decimal::ZERO || !in_range(self.pay_base) {
            return Some("pay_base must be in (0, 9999999999]");
        }
        if !in_range(self.base_cash) || !in_range(self.foreign_base) || !in_range(self.change_base)
        {
            return Some("amounts must be in [0, 9999999999]");
        }
        if self.cr_code <= 1 || self.cr_code > 9999 {
            return Some("cr_code must be in 2..9999");
        }
        if self.foreign_amount <= Decimal::ZERO || !in_range(self.foreign_amount) {
            return Some("foreign_amount must be in (0, 9999999999]");
        }
        None
    }
}

impl WireJson for OrderCurrencyTenderPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("pay_base").decimal(&self.pay_base);
        w.key("base_cash").decimal(&self.base_cash);
        w.key("cr_code").int(self.cr_code.into());
        w.key("foreign_amount").decimal(&self.foreign_amount);
        w.key("foreign_base").decimal(&self.foreign_base);
        w.key("change_base").decimal(&self.change_base);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCurrencyTenderPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            pay_base: o.decimal("pay_base")?,
            base_cash: o.decimal("base_cash")?,
            cr_code: o.int("cr_code")?,
            foreign_amount: o.decimal("foreign_amount")?,
            foreign_base: o.decimal("foreign_base")?,
            change_base: o.decimal("change_base")?,
            cap_to_due: false,
        })
    }
}

/// Payload of `order.tender_foreign` as the cloud sends it (RT-2973; azolo-pda-order `OrderTenderForeignPayload`): one
/// foreign cash tender, no base cash. `pay_base` is what it settles, `change_base` the base change returned;
/// `ex_rate` and `reference` are the cashier's rate and label (not written by the agent).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTenderForeignPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// The foreign currency (`CurrencyDef.CrCode`, above 1).
    pub cr_code: i32,
    /// What this payment settles, base currency.
    pub pay_base: Decimal,
    /// Foreign cash handed over, in that currency.
    pub foreign_amount: Decimal,
    /// Change returned in base currency.
    pub change_base: Decimal,
    /// The rate the cloud priced `pay_base` with.
    pub ex_rate: Decimal,
    /// Free label of the tender.
    pub reference: Option<String>,
}

impl OrderTenderForeignPayload {
    /// The same settlement as an `order.currency_tender` payload: no base cash, the foreign cash is
    /// `pay_base + change_base` in the base currency.
    pub fn to_currency_tender(&self) -> OrderCurrencyTenderPayload {
        OrderCurrencyTenderPayload {
            rvc_no: self.rvc_no,
            check_no: self.check_no,
            cashier: self.cashier.clone(),
            pay_base: self.pay_base,
            base_cash: Decimal::ZERO,
            cr_code: self.cr_code,
            foreign_amount: self.foreign_amount,
            foreign_base: self.pay_base + self.change_base,
            change_base: self.change_base,
            cap_to_due: true,
        }
    }

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.ex_rate < Decimal::ZERO || !in_range(self.ex_rate) {
            return Some("ex_rate must be in [0, 9999999999]");
        }
        if self.reference.as_deref().is_some_and(|n| utf16_len(n) > 30) {
            return Some("reference must be at most 30 characters");
        }
        self.to_currency_tender().problem()
    }
}

impl WireJson for OrderTenderForeignPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("cr_code").int(self.cr_code.into());
        w.key("pay_base").decimal(&self.pay_base);
        w.key("foreign_amount").decimal(&self.foreign_amount);
        w.key("change_base").decimal(&self.change_base);
        w.key("ex_rate").decimal(&self.ex_rate);
        json::opt_str(w, "reference", &self.reference);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTenderForeignPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            cr_code: o.int("cr_code")?,
            pay_base: o.decimal("pay_base")?,
            foreign_amount: o.decimal("foreign_amount")?,
            change_base: o.decimal("change_base")?,
            ex_rate: o.decimal("ex_rate")?,
            reference: o.opt_string("reference")?,
        })
    }
}

/// Payload of `order.deposit_settle`: take or release the card deposit of a check so that it equals the deposit its
/// lines require (`ItemDef.ICost` x qty).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderDepositSettlePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// Card number (`MoneyCardAccount.CardID`).
    pub card_id: String,
}

impl OrderDepositSettlePayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        header_problem(self.rvc_no, self.check_no, &self.cashier)
            .or_else(|| card_problem(&self.card_id))
    }
}

impl WireJson for OrderDepositSettlePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("card_id").string(&self.card_id);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderDepositSettlePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            card_id: o.string("card_id")?,
        })
    }
}

/// Payload of `member.points_balance`: the sum of `MemberPoint.Point` of one member.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemberPointsBalancePayload {
    /// `MemberList.MemberID`.
    pub member_id: String,
}

impl MemberPointsBalancePayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if blank(&self.member_id) || utf16_len(&self.member_id) > 30 {
            return Some("member_id must be 1..30 characters");
        }
        None
    }
}

impl WireJson for MemberPointsBalancePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("member_id").string(&self.member_id);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MemberPointsBalancePayload {
            member_id: o.string("member_id")?,
        })
    }
}
