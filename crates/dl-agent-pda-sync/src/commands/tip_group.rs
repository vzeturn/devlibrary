//! The seam of `pos.tip_group_sync` (RT-1776 S097, ADR 0219): writes the cloud's active tip groups
//! into the POS database's `dbo.TipGroup` (`IClass`, `TipClass`, `TipRate`), the table POS WIN's
//! frmTipGroup fills. The payload is one full snapshot: the table is emptied and rewritten in the
//! command transaction, so a deactivated group or a moved class leaves no row behind and a replay
//! (`run_once`) never writes twice. `TipRate` stays NULL (the cloud group has no rate). A store
//! without the table refuses the command with `tip_group_table_missing`, nothing written. The
//! executor side is `executor/tip_group.rs`, the SQL is in `sql_tip_group`.

use super::error::Result;
use crate::contracts::wire::TipGroupRow;
use crate::util::ctx::Ctx;

/// The writes of `pos.tip_group_sync` inside the transaction of
/// [`super::SiteCommandStore::run_once`]; every value is a parameter.
pub trait TipGroupUnit {
    /// True when the POS database has `dbo.TipGroup`.
    fn tip_group_table_exists(&mut self, ctx: &Ctx) -> Result<bool>;

    /// Replaces every row of `dbo.TipGroup` with `rows`; answers the rows written.
    fn replace_tip_groups(&mut self, rows: &[TipGroupRow], ctx: &Ctx) -> Result<u64>;
}
