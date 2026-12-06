//! The line edits of an open check (RT-2107 slice 2): `order.item_note` sets the kitchen note of one item line and
//! `order.item_qty` changes its quantity, as POS WIN does on its order screen. Both answer the check after the edit
//! (`OrderCheckResult`, `trn_seq` = the line that now carries the edit) and take the check state the user saw as the
//! envelope's `expected_hash`, like every order verb (RT-1309).

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn ids(rvc_no: i32, check_no: i64, trn_seq: i64, cashier: &str) -> Option<&'static str> {
    if rvc_no <= 0 {
        return Some("rvc_no must be positive");
    }
    if check_no <= 0 {
        return Some("check_no must be positive");
    }
    if trn_seq <= 0 {
        return Some("trn_seq must be positive");
    }
    if blank(cashier) {
        return Some("cashier is required");
    }
    None
}

/// Payload of [`order_command_types::ITEM_NOTE`](super::order_command_types::ITEM_NOTE): the line's new note, `None`
/// or blank to clear it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderItemNotePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The item line.
    pub trn_seq: i64,
    /// The new kitchen note; `None` or blank clears it.
    pub note: Option<String>,
    /// Cashier.
    pub cashier: String,
}

impl OrderItemNotePayload {
    /// Longest note (the item post's limit).
    pub const MAX_NOTE: usize = 250;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(why) = ids(self.rvc_no, self.check_no, self.trn_seq, &self.cashier) {
            return Some(why);
        }
        if self
            .note
            .as_deref()
            .is_some_and(|n| utf16_len(n) > Self::MAX_NOTE)
        {
            Some("note must be at most 250 characters")
        } else {
            None
        }
    }

    /// The note to write: trimmed, empty when cleared.
    pub fn text(&self) -> &str {
        self.note.as_deref().map_or("", str::trim)
    }
}

impl WireJson for OrderItemNotePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("trn_seq").int(self.trn_seq);
        json::opt_str(w, "note", &self.note);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderItemNotePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            trn_seq: o.int("trn_seq")?,
            note: o.opt_string("note")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Payload of [`order_command_types::ITEM_QTY`](super::order_command_types::ITEM_QTY): the line's new quantity.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderItemQtyPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The item line.
    pub trn_seq: i64,
    /// The new quantity, in (0, 9999] like an item post.
    pub qty: Decimal,
    /// Cashier.
    pub cashier: String,
}

impl OrderItemQtyPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(why) = ids(self.rvc_no, self.check_no, self.trn_seq, &self.cashier) {
            return Some(why);
        }
        if self.qty <= Decimal::ZERO || self.qty > Decimal::from(9999) {
            Some("qty must be in (0, 9999]")
        } else {
            None
        }
    }
}

impl WireJson for OrderItemQtyPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("trn_seq").int(self.trn_seq);
        w.key("qty").decimal(&self.qty);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderItemQtyPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            trn_seq: o.int("trn_seq")?,
            qty: o.decimal("qty")?,
            cashier: o.string("cashier")?,
        })
    }
}
