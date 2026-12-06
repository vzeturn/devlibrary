//! The tip and rounding verbs (RT-2107 S5): `order.tip_add` and `order.rounding_set` write the two money
//! lines of an open check that are not tenders, as POS WIN's tip entry and the cloud's `AddTipAsync` /
//! `SetRoundingAdjustmentAsync` do: a TrnCode 800 line (a positive charge, ItemCode 'TIP') and the single TrnCode
//! 810 rounding line (a negative adjustment, replaced on every call, cleared by a null or zero amount). Both answer
//! with the check read back, like a tender. The verb names live in [`super::money_command_types`] so the heartbeat
//! advertises them with the other money verbs.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

fn bad_cashier(cashier: &str) -> bool {
    cashier.trim().is_empty() || utf16_len(cashier) > OrderTipAddPayload::MAX_CASHIER
}

fn max_amount() -> Decimal {
    Decimal::from(9_999_999_999_i64)
}

fn opt_decimal(o: &Obj<'_>, name: &str) -> Result<Option<Decimal>, ReadError> {
    if o.get_non_null(name).is_some() {
        o.decimal(name).map(Some)
    } else {
        Ok(None)
    }
}

/// Payload of `order.tip_add`: one tip line of `amount` (base currency, positive) on the open check.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderTipAddPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// The tip, base currency, in (0, 9999999999].
    pub amount: Decimal,
}

impl OrderTipAddPayload {
    /// Longest cashier.
    pub const MAX_CASHIER: usize = 10;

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
        if self.amount <= Decimal::ZERO || self.amount > max_amount() {
            return Some("amount must be in (0, 9999999999]");
        }
        None
    }
}

impl WireJson for OrderTipAddPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("amount").decimal(&self.amount);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderTipAddPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            amount: o.decimal("amount")?,
        })
    }
}

/// Payload of `order.rounding_set`: the check's rounding adjustment. `amount` is the signed adjustment in the base
/// currency as the cloud sends it (the stored 810 line carries its negation); null or zero clears the line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderRoundingSetPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// The adjustment; null clears.
    pub amount: Option<Decimal>,
}

impl OrderRoundingSetPayload {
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
        if self
            .amount
            .is_some_and(|a| a > max_amount() || a < Decimal::from(-9_999_999_999_i64))
        {
            return Some("amount must be within +-9999999999");
        }
        None
    }
}

impl WireJson for OrderRoundingSetPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        if let Some(a) = &self.amount {
            w.key("amount").decimal(a);
        }
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderRoundingSetPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            amount: opt_decimal(&o, "amount")?,
        })
    }
}
