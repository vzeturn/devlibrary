//! The FOC (complimentary) settlement verb (RT-2107 slice 6): `order.foc_settle` posts one FOC tender (a
//! `TransactionCode` of `TrnType` 110) to an open check the way POS WIN's FOC payment does, with the reason in the line
//! description. The staff allowance (FOCStaff limits) is the cloud's decision (it reads the mirrored roster and its own
//! settlement log); the store checks only what it owns: the code, the amount against what the check still owes, the
//! tender lock. The verb name lives in [`super::money_command_types`].

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Rejection reasons of the FOC verb (snake_case in `last_error`), on top of the money reasons
/// (`check_not_found`, `bill_not_open`, `tender_locked`).
pub mod foc_command_reasons {
    /// The code is not a `dbo.TransactionCode` row of `TrnType` 110.
    pub const FOC_CODE_INVALID: &str = "foc_code_invalid";
    /// The FOC amount is above what the check still owes (`SUM(BaseTTL)`).
    pub const FOC_OVER_DUE: &str = "foc_over_due";
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

/// Payload of `order.foc_settle`: `amount` is in the base currency, `trn_code`/`trn_sub` the FOC transaction code.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderFocSettlePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Cashier.
    pub cashier: String,
    /// FOC transaction code (`TransactionCode.TrnCode`).
    pub trn_code: i32,
    /// FOC transaction sub code (`TransactionCode.TrnSubCode`).
    pub trn_sub: i32,
    /// What is comped, base currency.
    pub amount: Decimal,
    /// The FOC reason label (e.g. OFFICE CHECK), stored in the line description.
    pub label: String,
    /// The staff or approver note, appended as `/<note>` to the description.
    pub note: Option<String>,
}

impl OrderFocSettlePayload {
    /// Longest cashier.
    pub const MAX_CASHIER: usize = 10;
    /// Longest label.
    pub const MAX_LABEL: usize = 100;
    /// Longest note.
    pub const MAX_NOTE: usize = 50;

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
        if !(200..=9999).contains(&self.trn_code) {
            return Some("trn_code must be in 200..9999");
        }
        if !(0..=9999).contains(&self.trn_sub) {
            return Some("trn_sub must be in 0..9999");
        }
        if self.amount <= Decimal::ZERO || self.amount > Decimal::from(9_999_999_999_i64) {
            return Some("amount must be in (0, 9999999999]");
        }
        if blank(&self.label) || utf16_len(&self.label) > Self::MAX_LABEL {
            return Some("label must be 1..100 characters");
        }
        if self
            .note
            .as_deref()
            .is_some_and(|n| utf16_len(n) > Self::MAX_NOTE)
        {
            return Some("note must be at most 50 characters");
        }
        None
    }
}

impl WireJson for OrderFocSettlePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("cashier").string(&self.cashier);
        w.key("trn_code").int(self.trn_code.into());
        w.key("trn_sub").int(self.trn_sub.into());
        w.key("amount").decimal(&self.amount);
        w.key("label").string(&self.label);
        json::opt_str(w, "note", &self.note);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderFocSettlePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            cashier: o.string("cashier")?,
            trn_code: o.int("trn_code")?,
            trn_sub: o.int("trn_sub")?,
            amount: o.decimal("amount")?,
            label: o.string("label")?,
            note: o.opt_string("note")?,
        })
    }
}
