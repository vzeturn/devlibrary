//! The discount verbs (RT-2107 slice 1): `order.discount_apply` and `order.discount_remove` write a store discount code
//! into the SMILE_POS open-check tables the way POS WIN does at the counter (`frmCheck.DiscountByCode` for a whole-bill
//! discount, `frmDiscountAdv.Discount` for one selected line): one negative discount line per item class
//! (`TransactionCode` discount range, 110 preferred), `DscRef` on the discounted sale lines, then `UpdateTmpInvoice`.
//! The verb names live in [`super::money_command_types`] so the heartbeat advertises them with the other money verbs.

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Rejection reasons of the discount verbs (snake_case in `last_error`).
pub mod discount_command_reasons {
    /// The check is not an open check of the RVC (missing, closed or not `Status` 1).
    pub const CHECK_NOT_OPEN: &str = "check_not_open";
    /// The target line (apply) or the discount line (remove) is not a line of the check.
    pub const LINE_NOT_FOUND: &str = "line_not_found";
    /// The target line was voided or is itself a void/refund line (`RefundRef`, `tmpTrnInfo.Void`).
    pub const LINE_VOIDED: &str = "line_voided";
    /// No `dbo.DiscountCode` row carries the code.
    pub const DISCOUNT_CODE_UNKNOWN: &str = "discount_code_unknown";
    /// The code or its flags forbid this discount here: no `DiscountDtl` row for the class and meal period, the line
    /// already discounted (`DscRef`), a code POS WIN never offers a cashier (`IsOpen` 0, voucher, staff), nothing left to
    /// discount, or no discount transaction code configured.
    pub const DISCOUNT_NOT_ALLOWED: &str = "discount_not_allowed";
    /// The check no longer has the state the user saw (`state_fingerprint`, scheme `cs1:`).
    pub const STATE_CHANGED: &str = "state_changed";
    /// A tender is already on the check (POS WIN: "Payment exists, cannot apply discount!").
    pub const BILL_HAS_PAYMENT: &str = "bill_has_payment";
    /// The discount is above the line or class amount (POS WIN: "Discount Amount > Class Amount!").
    pub const DISCOUNT_EXCEEDS_LINE: &str = "discount_exceeds_line";
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn bad_cashier(cashier: &str) -> bool {
    blank(cashier) || utf16_len(cashier) > OrderDiscountApplyPayload::MAX_CASHIER
}

fn fingerprint_problem(f: &str) -> Option<&'static str> {
    if blank(f) {
        Some("state_fingerprint is required")
    } else if utf16_len(f) > OrderDiscountApplyPayload::MAX_FINGERPRINT {
        Some("state_fingerprint must be at most 64 characters")
    } else {
        None
    }
}

fn opt_decimal(o: &Obj<'_>, name: &str) -> Result<Option<Decimal>, ReadError> {
    if o.get_non_null(name).is_some() {
        o.decimal(name).map(Some)
    } else {
        Ok(None)
    }
}

fn write_opt_decimal(w: &mut Writer, name: &str, v: Option<Decimal>) {
    if let Some(d) = v {
        w.key(name).decimal(&d);
    }
}

/// Payload of `order.discount_apply`: `target_trn_seq` null discounts the whole bill (every item class the code has a
/// `DiscountDtl` row for), else that one sale line. `percent` or `amount` (base currency, as a tender amount) overrides
/// the code's own rate; both null take the code's `DscAmount` (`DscByAmount`) or its per-class `DiscountDtl` rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderDiscountApplyPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The sale line to discount; `None` for a whole-bill discount.
    pub target_trn_seq: Option<i64>,
    /// `dbo.DiscountCode.DscCode`.
    pub dsc_code: String,
    /// Rate in percent, (0, 100].
    pub percent: Option<Decimal>,
    /// Amount in the base currency, (0, 9999999999], at most 2 decimals.
    pub amount: Option<Decimal>,
    /// Text of the discount line (`TrnDesc`, TCVN3); the code's name when absent.
    pub reason: Option<String>,
    /// Cashier.
    pub cashier: String,
    /// Workstation (carried for the audit trail; POS WIN's discount line has no workstation column).
    pub workstation: Option<String>,
    /// Check state the user saw (`CheckStateFingerprint`, `cs1:`).
    pub state_fingerprint: String,
}

impl OrderDiscountApplyPayload {
    /// Longest cashier (`tmpTrn.Cashier`).
    pub const MAX_CASHIER: usize = 10;
    /// Longest code (`DiscountCode.DscCode`).
    pub const MAX_DSC_CODE: usize = 20;
    /// Longest reason (`tmpTrn.TrnDesc`).
    pub const MAX_REASON: usize = 30;
    /// Longest workstation (`tmpInvoice.WSID`).
    pub const MAX_WORKSTATION: usize = 20;
    /// Longest fingerprint.
    pub const MAX_FINGERPRINT: usize = 64;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if self.target_trn_seq.is_some_and(|s| s <= 0) {
            return Some("target_trn_seq must be positive or null");
        }
        if blank(&self.dsc_code)
            || utf16_len(&self.dsc_code) > Self::MAX_DSC_CODE
            || self.dsc_code != self.dsc_code.trim()
        {
            return Some("dsc_code must be 1..20 characters without surrounding spaces");
        }
        if self.percent.is_some() && self.amount.is_some() {
            return Some("percent and amount are exclusive");
        }
        if self
            .percent
            .is_some_and(|p| p <= Decimal::ZERO || p > Decimal::from(100))
        {
            return Some("percent must be in (0, 100]");
        }
        if let Some(a) = self.amount {
            if a <= Decimal::ZERO || a > Decimal::from(9_999_999_999_i64) {
                return Some("amount must be in (0, 9999999999]");
            }
            if a.round(2) != a {
                return Some("amount must have at most 2 decimals");
            }
        }
        if self
            .reason
            .as_deref()
            .is_some_and(|r| utf16_len(r) > Self::MAX_REASON)
        {
            return Some("reason must be at most 30 characters");
        }
        if bad_cashier(&self.cashier) {
            return Some("cashier must be 1..10 characters");
        }
        if self
            .workstation
            .as_deref()
            .is_some_and(|w| utf16_len(w) > Self::MAX_WORKSTATION)
        {
            return Some("workstation must be at most 20 characters");
        }
        fingerprint_problem(&self.state_fingerprint)
    }
}

impl WireJson for OrderDiscountApplyPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        json::opt_int(w, "target_trn_seq", self.target_trn_seq);
        w.key("dsc_code").string(&self.dsc_code);
        write_opt_decimal(w, "percent", self.percent);
        write_opt_decimal(w, "amount", self.amount);
        json::opt_str(w, "reason", &self.reason);
        w.key("cashier").string(&self.cashier);
        json::opt_str(w, "workstation", &self.workstation);
        w.key("state_fingerprint").string(&self.state_fingerprint);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderDiscountApplyPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            target_trn_seq: o.opt_int("target_trn_seq")?,
            dsc_code: o.string("dsc_code")?,
            percent: opt_decimal(&o, "percent")?,
            amount: opt_decimal(&o, "amount")?,
            reason: o.opt_string("reason")?,
            cashier: o.string("cashier")?,
            workstation: o.opt_string("workstation")?,
            state_fingerprint: o.string("state_fingerprint")?,
        })
    }
}

/// Applied result of `order.discount_apply`: the discount line written (the first one when a whole-bill discount
/// spans several item classes, one line per class as POS WIN writes it), the amount written (negative, the sum of
/// every line written, `tmpTrn.BaseTTL` units) and the check total after the recalculation (`tmpInvoice.TotalBase`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderDiscountApplyResult {
    /// `tmpTrn.TrnSeq` of the discount line.
    pub trn_seq: i64,
    /// Amount written, negative.
    pub amount: Decimal,
    /// `tmpInvoice.TotalBase` after `UpdateTmpInvoice`.
    pub check_total: Decimal,
}

impl WireJson for OrderDiscountApplyResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("trn_seq").int(self.trn_seq);
        w.key("amount").decimal(&self.amount);
        w.key("check_total").decimal(&self.check_total);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderDiscountApplyResult {
            trn_seq: o.int("trn_seq")?,
            amount: o.decimal("amount")?,
            check_total: o.decimal("check_total")?,
        })
    }
}

/// Payload of `order.discount_remove`: the discount line (`tmpTrn.TrnSeq`) to take off an open check.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderDiscountRemovePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The discount line.
    pub trn_seq: i64,
    /// Cashier.
    pub cashier: String,
    /// Check state the user saw (`cs1:`).
    pub state_fingerprint: String,
}

impl OrderDiscountRemovePayload {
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
            return Some("cashier must be 1..10 characters");
        }
        fingerprint_problem(&self.state_fingerprint)
    }
}

impl WireJson for OrderDiscountRemovePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("trn_seq").int(self.trn_seq);
        w.key("cashier").string(&self.cashier);
        w.key("state_fingerprint").string(&self.state_fingerprint);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderDiscountRemovePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            trn_seq: o.int("trn_seq")?,
            cashier: o.string("cashier")?,
            state_fingerprint: o.string("state_fingerprint")?,
        })
    }
}

/// Applied result of `order.discount_remove`: the check total after the recalculation (`tmpInvoice.TotalBase`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderDiscountRemoveResult {
    /// `tmpInvoice.TotalBase` after `UpdateTmpInvoice`.
    pub check_total: Decimal,
}

impl WireJson for OrderDiscountRemoveResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("check_total").decimal(&self.check_total);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderDiscountRemoveResult {
            check_total: o.decimal("check_total")?,
        })
    }
}
