//! The closed-bill void verb (RT-2107): `order.check_void_closed` replays POS WIN 6.091's void of a closed check (re-open, void
//! every line payments first, leave the empty bill as `InvoiceCxl` `Z_CANCEL`) in one store transaction
//! (`commands::batches_void_closed`). The verb name lives in [`super::money_command_types`]; the payload mirrors
//! [`super::OrderCheckReopenPayload`] plus the void reason POS WIN asks for (`frmVoidReason`, stored in `VoidTrn.StsCode1`).

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Rejection reasons of `order.check_void_closed` (snake_case in `last_error`), on top of the reopen reasons
/// (`check_not_closed`, `check_not_found`, `folio_reverse_required`, `folio_closed`, `room_no_post`, `folio_post_missing`,
/// `meal_period_unknown`). Every one wrote nothing.
pub mod void_closed_command_reasons {
    /// `GlobPara AllowReOpenChk` is 0 or absent (POS WIN: "Function is not Allowed").
    pub const REOPEN_NOT_ALLOWED: &str = "reopen_not_allowed";
    /// The cashier has no `ClerkPermission` row for `PT_ReOpen` or `PT_CanVoid` (POS WIN: "You are not authorized!").
    pub const PERMISSION_DENIED: &str = "permission_denied";
    /// The bill is not of the outlet's current POS business date (POS WIN lists only those for a re-open).
    pub const CHECK_NOT_CURRENT_DAY: &str = "check_not_current_day";
    /// A card line carries a Shift4 invoice: its void is a gateway call (`CCVoidInvoice`) the agent cannot make.
    pub const SHIFT4_CARD_VOID: &str = "shift4_card_void";
    /// A money-card line on a store whose money cards live remotely (`GlobPara MCardURL`, web command M07).
    pub const MONEY_CARD_REMOTE: &str = "money_card_remote";
    /// Food court mode: the card deposit release (POS WIN form state) is not replayed.
    pub const FOOD_COURT_UNSUPPORTED: &str = "food_court_unsupported";
    /// An A/R tender whose A/R database (`GlobPara ARDatabase`) the agent cannot reach.
    pub const AR_DB_UNREACHABLE: &str = "ar_db_unreachable";
    /// A member award to take back in a member database (`GlobPara MBRDatabase`) the agent cannot reach.
    pub const MEMBER_DB_UNREACHABLE: &str = "member_db_unreachable";
    /// The store lacks a table or column the void writes (`VoidTrn`, `InvoiceCxl`, the money-card columns).
    pub const SCHEMA_UNSUPPORTED: &str = "schema_unsupported";
    /// A line no void rule reaches is left, so the bill cannot be left empty.
    pub const VOID_LINES_LEFT: &str = "void_lines_left";
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

/// Payload of `order.check_void_closed`: the closed check, the cashier (who must hold `PT_ReOpen` and `PT_CanVoid` on the
/// store and is also the approver) and the void reason.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckVoidClosedPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier (`CashierDef.Initial`).
    pub cashier: String,
    /// The void reason (3..200 characters), stored in `VoidTrn.StsCode1` cut to its width.
    pub reason: String,
}

impl OrderCheckVoidClosedPayload {
    /// Longest cashier.
    pub const MAX_CASHIER: usize = 10;
    /// Shortest reason.
    pub const MIN_REASON: usize = 3;
    /// Longest reason.
    pub const MAX_REASON: usize = 200;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if blank(&self.cashier) || utf16_len(&self.cashier) > Self::MAX_CASHIER {
            return Some("cashier must be 1..10 characters");
        }
        let reason = utf16_len(self.reason.trim());
        if !(Self::MIN_REASON..=Self::MAX_REASON).contains(&reason) {
            return Some("reason must be 3..200 characters");
        }
        None
    }
}

impl WireJson for OrderCheckVoidClosedPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("reason").string(&self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckVoidClosedPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            reason: o.string("reason")?,
        })
    }
}

/// Applied result of `order.check_void_closed`: the bill is gone from the open and closed tables (its header is in
/// `InvoiceCxl`), `voided_lines` `VoidTrn` rows were written, `voided_total` is the closed bill's `TotalBase` as stored, and
/// the Front Office reversal is reported as `order.check_reopen` reports it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckVoidClosedResult {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// `VoidTrn` rows written.
    pub voided_lines: i32,
    /// The closed bill's `TotalBase`, as stored.
    pub voided_total: Decimal,
    /// The close's Front Office post was reversed.
    pub folio_reversed: bool,
    /// The folio the reversal posted to (0 when none).
    pub folio_num: i64,
    /// `PostInterfaceTransactionToFolio` calls of the reversal.
    pub reversed_lines: i32,
    /// Sum of the amounts the reversal posted, base currency (0 when nothing was reversed).
    pub reversed_amount: Decimal,
}

impl OrderCheckVoidClosedResult {
    /// The applied result of a closed-bill void, if `element` is one.
    pub fn result_from(element: Option<&dl_json::Value>) -> Option<OrderCheckVoidClosedResult> {
        element.and_then(OrderCheckVoidClosedResult::from_element)
    }
}

impl WireJson for OrderCheckVoidClosedResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("voided_lines").int(self.voided_lines.into());
        w.key("voided_total").decimal(&self.voided_total);
        w.key("folio_reversed").bool(self.folio_reversed);
        w.key("folio_num").int(self.folio_num);
        w.key("reversed_lines").int(self.reversed_lines.into());
        w.key("reversed_amount").decimal(&self.reversed_amount);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckVoidClosedResult {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            voided_lines: o.int("voided_lines")?,
            voided_total: o.decimal("voided_total")?,
            folio_reversed: o.bool("folio_reversed")?,
            folio_num: o.int("folio_num")?,
            reversed_lines: o.int("reversed_lines")?,
            reversed_amount: o.decimal("reversed_amount")?,
        })
    }
}
