//! Money verbs (`Wire/MoneyCommands.cs`, `Wire/OrderRoomChargePayload.cs`; ADR 0174, ADR 0179):
//! tenders, the room charge and the close of a check, written with the legacy PDA batches so
//! POS WIN and PDAOrder settle the same bills.

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::contracts::wire::OrderCheckResult;
use crate::util::stj::{Obj, ReadError, Writer};

/// Wire names of the money verbs.
pub mod money_command_types {
    /// Add one base-currency tender (`dbo.tmpTrn` + `dbo.UpdateTmpInvoice`; cash also writes a
    /// `dbo.tmpPayment` row, as POS WIN does).
    pub const TENDER_ADD: &str = "order.tender_add";
    /// Remove one tender line of an open check, with its `dbo.tmpPayment` rows.
    pub const TENDER_REMOVE: &str = "order.tender_remove";
    /// Close a balanced check: tmp* rows move to Trn/Invoice/Payment/TaxTable with a
    /// `CloseNumber`.
    pub const CHECK_CLOSE: &str = "order.check_close";
    /// Charge an open check to the Front Office folio of an in-house room (RT-1327), as POS
    /// WIN's ROOM CHARGE tender does. Both agents run it (ADR 0179).
    pub const ROOM_CHARGE: &str = "order.room_charge";
    /// Reopen a closed check (RT-1766 S085): Invoice/Trn/Payment/... rows back to the open-check
    /// tables, with the reversal of the close's Front Office post (POS WIN reopen).
    pub const CHECK_REOPEN: &str = "order.check_reopen";
    /// Apply a store discount code to a line or the whole open check (RT-2107, POS WIN DiscountByCode).
    pub const DISCOUNT_APPLY: &str = "order.discount_apply";
    /// Remove one discount line of an open check (RT-2107).
    pub const DISCOUNT_REMOVE: &str = "order.discount_remove";
    /// Add one tip line (TrnCode 800) to an open check (RT-2107 S5).
    pub const TIP_ADD: &str = "order.tip_add";
    /// Set or clear the rounding adjustment line (TrnCode 810) of an open check (RT-2107 S5).
    pub const ROUNDING_SET: &str = "order.rounding_set";
    /// Settle part or all of an open check as a FOC (complimentary) tender (RT-2107 S6, POS WIN FOC payment).
    pub const FOC_SETTLE: &str = "order.foc_settle";
    /// Draw a gift card (money card) onto an open check (RT-2107, POS WIN gift card tender).
    pub const GIFTCARD_TENDER: &str = "order.giftcard_tender";
    /// The cloud's name (RT-3818) of the gift card tender: handled like [`GIFTCARD_TENDER`] after mapping the payload
    /// (`OrderTenderGiftcardPayload`).
    pub const TENDER_GIFTCARD: &str = "order.tender_giftcard";
    /// Cash settle with base currency and one foreign currency (RT-2107, POS WIN foreign currency payment).
    pub const CURRENCY_TENDER: &str = "order.currency_tender";
    /// The cloud's name (RT-2973, RT-3599) of the foreign-currency cash tender: one foreign currency, no base cash.
    /// Handled like [`CURRENCY_TENDER`] after mapping the payload (`OrderTenderForeignPayload`).
    pub const TENDER_FOREIGN: &str = "order.tender_foreign";
    /// A deposit tender of an open check (RT-3816): PaymentMode PMode 'DEPOSIT' else PNo 31, one tmpTrn line.
    pub const TENDER_DEPOSIT: &str = "order.tender_deposit";
    /// Take or release the card deposit of a check (RT-2107, POS WIN deposit, MoneyCardTrn 304).
    pub const DEPOSIT_SETTLE: &str = "order.deposit_settle";
    /// Read the member points balance (RT-2107, POS WIN member points).
    pub const POINTS_BALANCE: &str = "member.points_balance";
    /// Void a closed check as POS WIN does (RT-2107): re-open, void every line, archive the header to `InvoiceCxl` as `Z_CANCEL`.
    pub const CHECK_VOID_CLOSED: &str = "order.check_void_closed";
    /// All money verbs.
    pub const ALL: &[&str] = &[
        TENDER_ADD,
        TENDER_REMOVE,
        CHECK_CLOSE,
        ROOM_CHARGE,
        CHECK_REOPEN,
        DISCOUNT_APPLY,
        DISCOUNT_REMOVE,
        TIP_ADD,
        ROUNDING_SET,
        FOC_SETTLE,
        GIFTCARD_TENDER,
        TENDER_GIFTCARD,
        CURRENCY_TENDER,
        TENDER_FOREIGN,
        TENDER_DEPOSIT,
        DEPOSIT_SETTLE,
        POINTS_BALANCE,
        CHECK_VOID_CLOSED,
    ];
}

/// Rejection reasons of the money verbs (ADR 0174), on top of the order reasons.
pub mod money_command_reasons {
    /// A non cash/card tender is already on the check (SMILE: "There already another payment!").
    pub const TENDER_LOCKED: &str = "tender_locked";
    /// The payment type has no `dbo.PaymentMode` row with a transaction code.
    pub const TENDER_NOT_CONFIGURED: &str = "tender_not_configured";
    /// A credit-card tender (TrnCode 400) came without a card type.
    pub const INVALID_CARD_TYPE: &str = "invalid_card_type";
    /// The site requires a bill number and none, or one of the wrong length, came.
    pub const BILL_NUMBER_INVALID: &str = "bill_number_invalid";
    /// The bill number is already on a closed bill.
    pub const BILL_NUMBER_IN_USE: &str = "bill_number_in_use";
    /// The tender line to remove is not a tender of the check.
    pub const TENDER_NOT_FOUND: &str = "tender_not_found";
    /// The close found the items above the tenders (`SUM(BaseTTL)` > 0).
    pub const UNDERPAID: &str = "not_balanced_underpaid";
    /// The close found the tenders above the items (`SUM(BaseTTL)` < 0).
    pub const OVERPAID: &str = "not_balanced_overpaid";
    /// Room charge: the room has no in-house folio.
    pub const ROOM_NOT_IN_HOUSE: &str = "room_not_in_house";
    /// Room charge: the folio is in house but closed to postings (`Folio.NoPostFlag`).
    pub const ROOM_NO_POST: &str = "room_no_post";
    /// Room charge: the given folio is not an in-house folio of the room.
    pub const FOLIO_MISMATCH: &str = "folio_mismatch";
    /// Room charge without a folio on a room with several in-house folios.
    pub const FOLIO_AMBIGUOUS: &str = "folio_ambiguous";
    /// Room charge above what the check still owes.
    pub const ABOVE_BALANCE: &str = "room_charge_above_balance";
    /// Room charge or close: the folio does not exist or is checked out (not `FolioStatus` 2
    /// or 6; 2 for a room charge), as the PMS `MM_PosFolioPostGuard` (RT-1558 S028).
    pub const FOLIO_CLOSED: &str = "folio_closed";
    /// Room charge or close: the folio's active (`'A'`) balance plus the charge is above its
    /// positive `Folio.CreditLimit` (POS WIN: "Bill is over Credit Limit!", RT-1558 S028).
    pub const OVER_CREDIT_LIMIT: &str = "room_charge_over_credit_limit";
    /// The Front Office interface is not configured for this check, or the post to the folio
    /// cannot be done or failed (ADR 0179): nothing was written, the check stays open.
    pub const FOLIO_POST_REQUIRED: &str = "folio_post_required";
    /// Reopen: the check is not closed (still open, or open lines are left): nothing was written.
    pub const CHECK_NOT_CLOSED: &str = "check_not_closed";
    /// Reopen: the store posts this check to its Front Office and the reversal of that post cannot
    /// be done or failed (RT-1766): nothing was written, the bill stays closed.
    pub const FOLIO_REVERSE_REQUIRED: &str = "folio_reverse_required";
    /// Reopen: the folio does not hold the close's post in full (no row of the check, or its net
    /// differs from what the reversal would post: voided or moved in the Front Office): nothing
    /// was written, the bill stays closed.
    pub const FOLIO_POST_MISSING: &str = "folio_post_missing";
    /// Reopen: the close's folio rows carry no single meal period, so the reversal cannot hit
    /// the close's own revenue links: nothing was written, the bill stays closed.
    pub const MEAL_PERIOD_UNKNOWN: &str = "meal_period_unknown";
    /// Tip or rounding: the amount rounds to zero in the store's base currency (RT-2107 S5).
    pub const INVALID_AMOUNT: &str = "invalid_amount";
    /// The agent does not know the command type (both agents use this reason).
    pub const UNKNOWN_COMMAND_TYPE: &str = "unknown_command_type";
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

/// `string.Equals(t.Trim(), "TIP", StringComparison.OrdinalIgnoreCase)`.
fn is_tip(payment_type: &str) -> bool {
    payment_type
        .trim()
        .chars()
        .flat_map(char::to_uppercase)
        .eq("TIP".chars())
}

fn max_amount() -> Decimal {
    Decimal::from(9_999_999_999_i64)
}

fn bad_cashier(cashier: &str) -> bool {
    blank(cashier) || utf16_len(cashier) > OrderTenderAddPayload::MAX_CASHIER
}

fn bad_reference(reference: &Option<String>) -> bool {
    reference
        .as_deref()
        .is_some_and(|r| utf16_len(r) > OrderTenderAddPayload::MAX_REFERENCE)
}

fn code_problem(trn_code: Option<i32>, trn_sub: Option<i32>) -> Option<&'static str> {
    if trn_code.is_some_and(|c| !(200..=9999).contains(&c)) {
        return Some("trn_code must be in 200..9999");
    }
    if trn_sub.is_some_and(|s| !(0..=9999).contains(&s)) {
        Some("trn_sub must be in 0..9999")
    } else {
        None
    }
}

/// Payload of [`money_command_types::TENDER_ADD`]: `amount` is what the tender settles,
/// `tendered` what the guest handed over (cash above the amount is change), both in the base
/// currency. `payment_type` is `dbo.PaymentMode.PType`; `trn_code`/`trn_sub` carry the code
/// of the cloud's payment-mode config (RT-1297), absent the store resolves it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTenderAddPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// `dbo.PaymentMode.PType` (e.g. CASH, C.CARD).
    pub payment_type: String,
    /// What the tender settles.
    pub amount: Decimal,
    /// What the guest handed over.
    pub tendered: Decimal,
    /// Reference.
    pub reference: Option<String>,
    /// Card type (credit card tenders).
    pub card_type: Option<i32>,
    /// Bill number.
    pub bill_no: Option<String>,
    /// Settlement code of the cloud config.
    pub trn_code: Option<i32>,
    /// Settlement sub code of the cloud config.
    pub trn_sub: Option<i32>,
}

impl OrderTenderAddPayload {
    /// Longest cashier.
    pub const MAX_CASHIER: usize = 10;
    /// Longest payment type.
    pub const MAX_PAYMENT_TYPE: usize = 20;
    /// Longest reference.
    pub const MAX_REFERENCE: usize = 50;
    /// Longest bill number.
    pub const MAX_BILL_NO: usize = 30;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if bad_cashier(&self.cashier) {
            return Some("cashier must be 1..10 characters");
        }
        if blank(&self.payment_type) || utf16_len(&self.payment_type) > Self::MAX_PAYMENT_TYPE {
            return Some("payment_type must be 1..20 characters");
        }
        if is_tip(&self.payment_type) {
            return Some("a tip is not a tender");
        }
        if self.amount <= Decimal::ZERO || self.amount > max_amount() {
            return Some("amount must be in (0, 9999999999]");
        }
        if self.tendered < self.amount {
            return Some("tendered must be >= amount");
        }
        if bad_reference(&self.reference) {
            return Some("reference must be at most 50 characters");
        }
        if self
            .bill_no
            .as_deref()
            .is_some_and(|b| utf16_len(b) > Self::MAX_BILL_NO)
        {
            return Some("bill_no must be at most 30 characters");
        }
        code_problem(self.trn_code, self.trn_sub)
    }
}

impl WireJson for OrderTenderAddPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("payment_type").string(&self.payment_type);
        w.key("amount").decimal(&self.amount);
        w.key("tendered").decimal(&self.tendered);
        json::opt_str(w, "reference", &self.reference);
        json::opt_int(w, "card_type", self.card_type.map(i64::from));
        json::opt_str(w, "bill_no", &self.bill_no);
        json::opt_int(w, "trn_code", self.trn_code.map(i64::from));
        json::opt_int(w, "trn_sub", self.trn_sub.map(i64::from));
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTenderAddPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            payment_type: o.string("payment_type")?,
            amount: o.decimal("amount")?,
            tendered: o.decimal("tendered")?,
            reference: o.opt_string("reference")?,
            card_type: o.opt_int("card_type")?,
            bill_no: o.opt_string("bill_no")?,
            trn_code: o.opt_int("trn_code")?,
            trn_sub: o.opt_int("trn_sub")?,
        })
    }
}

/// Payload of [`money_command_types::TENDER_REMOVE`]: the tender line (`tmpTrn.TrnSeq`) to
/// take off an open check.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTenderRemovePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The tender line.
    pub trn_seq: i64,
    /// Cashier.
    pub cashier: String,
}

impl OrderTenderRemovePayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if self.trn_seq <= 0 {
            return Some("trn_seq must be positive");
        }
        if bad_cashier(&self.cashier) {
            Some("cashier must be 1..10 characters")
        } else {
            None
        }
    }
}

impl WireJson for OrderTenderRemovePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("trn_seq").int(self.trn_seq);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTenderRemovePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            trn_seq: o.int("trn_seq")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Payload of [`money_command_types::CHECK_CLOSE`]. The applied result is an
/// [`OrderCheckCloseResult`]: the check has left the open checks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckClosePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
}

impl OrderCheckClosePayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if bad_cashier(&self.cashier) {
            Some("cashier must be 1..10 characters")
        } else {
            None
        }
    }
}

impl WireJson for OrderCheckClosePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckClosePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Applied result of [`money_command_types::CHECK_CLOSE`]: the closed bill as `dbo.Invoice`
/// holds it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckCloseResult {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// `Invoice.CloseNumber`.
    pub close_no: i64,
    /// Items total.
    pub sub_total: Decimal,
    /// Tenders total.
    pub total_paid: Decimal,
    /// The check was closed before this command.
    pub already_closed: bool,
}

impl OrderCheckCloseResult {
    /// `MoneyCommandJson.CloseResultFrom`: the applied result of a close, if it is one.
    pub fn result_from(element: Option<&dl_json::Value>) -> Option<OrderCheckCloseResult> {
        element.and_then(OrderCheckCloseResult::from_element)
    }
}

impl WireJson for OrderCheckCloseResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("close_no").int(self.close_no);
        w.key("sub_total").decimal(&self.sub_total);
        w.key("total_paid").decimal(&self.total_paid);
        w.key("already_closed").bool(self.already_closed);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckCloseResult {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            close_no: o.int("close_no")?,
            sub_total: o.decimal("sub_total")?,
            total_paid: o.decimal("total_paid")?,
            already_closed: o.bool("already_closed")?,
        })
    }
}

/// Payload of [`money_command_types::ROOM_CHARGE`] (RT-1327): charge `amount` of an open
/// check, in the base currency, to the Front Office folio of the in-house room `room_no`.
/// `folio_num` 0 asks the store for the room's one in-house, postable folio. The store reads
/// the guest from its own Front Office, so no guest name travels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderRoomChargePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// `Folio.RoomCode`.
    pub room_no: String,
    /// The folio, 0 for the room's one in-house folio.
    pub folio_num: i64,
    /// What the charge settles.
    pub amount: Decimal,
    /// Reference.
    pub reference: Option<String>,
    /// ROOM code of the cloud config.
    pub trn_code: Option<i32>,
    /// ROOM sub code of the cloud config.
    pub trn_sub: Option<i32>,
}

impl OrderRoomChargePayload {
    /// `Folio.RoomCode` and the legacy room-charge request allow 10 characters.
    pub const MAX_ROOM_NO: usize = 10;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if bad_cashier(&self.cashier) {
            return Some("cashier must be 1..10 characters");
        }
        if blank(&self.room_no)
            || utf16_len(&self.room_no) > Self::MAX_ROOM_NO
            || self.room_no != self.room_no.trim()
        {
            return Some("room_no must be 1..10 characters without surrounding spaces");
        }
        if self.folio_num < 0 {
            return Some("folio_num must be 0 (the room's folio) or positive");
        }
        if self.amount <= Decimal::ZERO || self.amount > max_amount() {
            return Some("amount must be in (0, 9999999999]");
        }
        if self.amount.round(2) != self.amount {
            return Some("amount must have at most 2 decimals");
        }
        if bad_reference(&self.reference) {
            return Some("reference must be at most 50 characters");
        }
        code_problem(self.trn_code, self.trn_sub)
    }
}

impl WireJson for OrderRoomChargePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("room_no").string(&self.room_no);
        w.key("folio_num").int(self.folio_num);
        w.key("amount").decimal(&self.amount);
        json::opt_str(w, "reference", &self.reference);
        json::opt_int(w, "trn_code", self.trn_code.map(i64::from));
        json::opt_int(w, "trn_sub", self.trn_sub.map(i64::from));
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderRoomChargePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            room_no: o.string("room_no")?,
            folio_num: o.int("folio_num")?,
            amount: o.decimal("amount")?,
            reference: o.opt_string("reference")?,
            trn_code: o.opt_int("trn_code")?,
            trn_sub: o.opt_int("trn_sub")?,
        })
    }
}

/// Payload of [`money_command_types::CHECK_REOPEN`] (RT-1766 S085): reopen a closed check. The
/// applied result is an [`OrderCheckReopenResult`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckReopenPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
}

impl OrderCheckReopenPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if bad_cashier(&self.cashier) {
            Some("cashier must be 1..10 characters")
        } else {
            None
        }
    }
}

impl WireJson for OrderCheckReopenPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckReopenPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Applied result of [`money_command_types::CHECK_REOPEN`]: the reopened check read back in the
/// command's transaction and what the Front Office reversal posted (`folio_reversed` false when
/// the store does not post this check to its Front Office).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckReopenResult {
    /// The open check after the reopen.
    pub check: OrderCheckResult,
    /// The close's Front Office post was reversed.
    pub folio_reversed: bool,
    /// The folio the reversal posted to (0 when none).
    pub folio_num: i64,
    /// `PostInterfaceTransactionToFolio` calls of the reversal.
    pub reversed_lines: i32,
    /// Sum of the amounts the reversal posted, base currency: the close's post negated, so
    /// below zero for a reversed charge (0 when nothing was reversed).
    pub reversed_amount: Decimal,
}

impl OrderCheckReopenResult {
    /// `MoneyCommandJson.ReopenResultFrom`: the applied result of a reopen, if it is one.
    pub fn result_from(element: Option<&dl_json::Value>) -> Option<OrderCheckReopenResult> {
        element.and_then(OrderCheckReopenResult::from_element)
    }
}

impl WireJson for OrderCheckReopenResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("check");
        self.check.write_json(w);
        w.key("folio_reversed").bool(self.folio_reversed);
        w.key("folio_num").int(self.folio_num);
        w.key("reversed_lines").int(self.reversed_lines.into());
        w.key("reversed_amount").decimal(&self.reversed_amount);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        let check = o
            .opt_obj("check", OrderCheckResult::read_json)?
            .ok_or_else(|| ReadError::new(&o.path_of("check"), "The reopened check is missing."))?;
        Ok(OrderCheckReopenResult {
            check,
            folio_reversed: o.bool("folio_reversed")?,
            folio_num: o.int("folio_num")?,
            reversed_lines: o.int("reversed_lines")?,
            reversed_amount: o.decimal("reversed_amount")?,
        })
    }
}
