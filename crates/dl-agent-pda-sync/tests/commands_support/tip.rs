//! The in-memory `pos.tip_group_sync` unit (RT-1776 S097): the POS database's `dbo.TipGroup`.

use dl_agent_pda_sync::commands::{Result, TipGroupUnit};
use dl_agent_pda_sync::contracts::wire::TipGroupRow;
use dl_agent_pda_sync::util::ctx::Ctx;

use super::Unit;

/// The fake's tip group table.
#[derive(Debug, Clone, Default)]
pub struct TipBook {
    /// `dbo.TipGroup` is absent.
    pub table_missing: bool,
    /// The rows of the table.
    pub rows: Vec<TipGroupRow>,
}

impl TipGroupUnit for Unit<'_> {
    fn tip_group_table_exists(&mut self, _: &Ctx) -> Result<bool> {
        Ok(!self.s.tip.table_missing)
    }

    fn replace_tip_groups(&mut self, rows: &[TipGroupRow], _: &Ctx) -> Result<u64> {
        self.s.tip.rows = rows.to_vec();
        Ok(rows.len() as u64)
    }
}
