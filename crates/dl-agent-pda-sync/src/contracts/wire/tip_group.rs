//! `pos.tip_group_sync` contract (`Wire/TipGroupStore.cs`, RT-1776 S097, ADR 0219): the cloud's
//! active tip groups written to the POS WIN table `dbo.TipGroup` (`IClass` int, `TipClass`
//! varchar(30), `TipRate` numeric, no outlet column) as one full snapshot: every row of the table
//! is replaced by the rows of the payload, so a deactivated group or a moved class leaves nothing
//! behind.

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Why a sync is refused.
pub mod tip_group_reasons {
    /// The POS database has no `dbo.TipGroup` table.
    pub const TABLE_MISSING: &str = "tip_group_table_missing";
}

/// Values of [`PosTipGroupSyncResult::outcome`].
pub mod tip_group_outcomes {
    /// The table now holds exactly the payload rows.
    pub const SYNCED: &str = "synced";
}

/// One `dbo.TipGroup` row: the item class and the name of the cloud group that holds it
/// (`TipRate` is left NULL: the cloud group has no rate).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TipGroupRow {
    /// The item class.
    pub item_class: i32,
    /// The tip class.
    pub tip_class: String,
}

impl WireJson for TipGroupRow {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("item_class").int(self.item_class.into());
        w.key("tip_class").string(&self.tip_class);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(TipGroupRow {
            item_class: o.int("item_class")?,
            tip_class: o.string("tip_class")?,
        })
    }
}

/// Payload of `pos.tip_group_sync` (`PosTipGroupSyncPayload`): the full set of rows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosTipGroupSyncPayload {
    /// The rows.
    pub rows: Vec<TipGroupRow>,
}

impl PosTipGroupSyncPayload {
    /// `MaxTipClass`: `TipGroup.TipClass` width.
    pub const MAX_TIP_CLASS: usize = 30;
    /// `MaxRows`: a snapshot larger than this is refused.
    pub const MAX_ROWS: usize = 1000;
    /// Every snapshot shares one aggregate, so snapshots apply in the order they were queued.
    pub const AGGREGATE_KEY: &'static str = "tip-groups";

    /// The validation problem, `None` when valid (`PosTipGroupSyncPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rows.len() > Self::MAX_ROWS {
            return Some("rows must be at most 1000");
        }
        let mut seen = std::collections::HashSet::new();
        for r in &self.rows {
            if r.item_class < 0 {
                return Some("item_class must not be negative");
            }
            if !(1..=Self::MAX_TIP_CLASS).contains(&utf16_len(r.tip_class.trim())) {
                return Some("tip_class must be 1..30 characters");
            }
            if !seen.insert(r.item_class) {
                return Some("item_class must be unique");
            }
        }
        None
    }
}

impl WireJson for PosTipGroupSyncPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rows");
        json::write_items(w, &self.rows);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosTipGroupSyncPayload {
            rows: o.list("rows", json::item)?,
        })
    }
}

/// Result of `pos.tip_group_sync` (`PosTipGroupSyncResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PosTipGroupSyncResult {
    /// The outcome.
    pub outcome: String,
    /// The written.
    pub written: i32,
}

impl WireJson for PosTipGroupSyncResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("outcome").string(&self.outcome);
        w.key("written").int(self.written.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(PosTipGroupSyncResult {
            outcome: o.string("outcome")?,
            written: o.int("written")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(c: i32, n: &str) -> TipGroupRow {
        TipGroupRow {
            item_class: c,
            tip_class: n.to_owned(),
        }
    }

    #[test]
    fn an_empty_snapshot_is_valid_and_a_duplicate_class_is_not() {
        assert_eq!(PosTipGroupSyncPayload::default().problem(), None);
        let p = PosTipGroupSyncPayload {
            rows: vec![row(1, "Bar"), row(1, "Kitchen")],
        };
        assert_eq!(p.problem(), Some("item_class must be unique"));
    }

    #[test]
    fn the_name_is_1_to_30_characters_and_the_class_not_negative() {
        let long = "x".repeat(31);
        let p = PosTipGroupSyncPayload {
            rows: vec![row(1, &long)],
        };
        assert_eq!(p.problem(), Some("tip_class must be 1..30 characters"));
        let p = PosTipGroupSyncPayload {
            rows: vec![row(-1, "Bar")],
        };
        assert_eq!(p.problem(), Some("item_class must not be negative"));
    }
}
