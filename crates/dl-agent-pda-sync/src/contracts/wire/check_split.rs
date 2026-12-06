//! `order.check_split` (RT-2107 S3): the four bill splits of the PDA (by item, by seat, equal by
//! guest count, by amount) on a `site_sync` store. The cloud picks the lines from its mirror (the
//! same `BillSplitter` rules as a cloud tenant) and the store opens a new check on the source's
//! table and moves those lines onto it in one transaction, the way `order.items_move` moves
//! them. `kind` names the split for the store log only; the lines are what moves.

use crate::contracts::WireJson;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// The `kind` values of [`OrderCheckSplitPayload`].
pub mod check_split_kinds {
    /// Caller-chosen lines.
    pub const ITEMS: &str = "items";
    /// Every line of the chosen seats.
    pub const SEATS: &str = "seats";
    /// The last share of an equal split by guest count.
    pub const GUESTS: &str = "guests";
    /// The leading lines that add up to the amount.
    pub const AMOUNT: &str = "amount";
    /// All of them.
    pub const ALL: &[&str] = &[ITEMS, SEATS, GUESTS, AMOUNT];
}

/// Payload of [`super::table_command_types::CHECK_SPLIT`]: `trn_seqs` move from `check_no` to a
/// new check opened on the same table for one guest. `state_fingerprint` is the `cs1:`
/// fingerprint of the source as the user saw it (the scheme of `expected_hash`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckSplitPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Source check.
    pub check_no: i64,
    /// One of [`check_split_kinds::ALL`].
    pub kind: String,
    /// The item lines that move to the new check.
    pub trn_seqs: Vec<i64>,
    /// Cashier (opens the new check).
    pub cashier: String,
    /// Expected fingerprint of the source.
    pub state_fingerprint: String,
}

impl OrderCheckSplitPayload {
    /// Most lines per split (as `order.items_move`).
    pub const MAX_LINES: usize = 200;
    /// Longest fingerprint.
    pub const MAX_FINGERPRINT: usize = 128;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if !check_split_kinds::ALL.contains(&self.kind.as_str()) {
            return Some("kind must be items, seats, guests or amount");
        }
        if self.trn_seqs.is_empty() || self.trn_seqs.len() > Self::MAX_LINES {
            return Some("trn_seqs must list 1..200 lines");
        }
        if self.trn_seqs.iter().any(|s| *s <= 0) {
            return Some("trn_seqs must be positive");
        }
        if self.cashier.trim().is_empty() {
            return Some("cashier is required");
        }
        let fp = self.state_fingerprint.trim();
        if fp.is_empty() || utf16_len(fp) > Self::MAX_FINGERPRINT {
            return Some("state_fingerprint must be 1..128 characters");
        }
        None
    }
}

impl WireJson for OrderCheckSplitPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("kind").string(&self.kind);
        w.key("trn_seqs");
        crate::contracts::json::write_ints(w, &self.trn_seqs);
        w.key("cashier").string(&self.cashier);
        w.key("state_fingerprint").string(&self.state_fingerprint);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckSplitPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            kind: o.string("kind")?,
            trn_seqs: o.list("trn_seqs", crate::contracts::json::int_item)?,
            cashier: o.string("cashier")?,
            state_fingerprint: o.string("state_fingerprint")?,
        })
    }
}
