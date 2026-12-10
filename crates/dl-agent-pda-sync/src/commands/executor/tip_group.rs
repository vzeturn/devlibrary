//! The executor side of `pos.tip_group_sync` (RT-1776 S097, ADR 0219): the snapshot, or a refusal
//! that writes nothing (`commands/tip_group.rs` holds the seam).

use super::SiteCommandExecutor;
use super::txn::REFUSED;
use crate::commands::error::{CommandError, Result};
use crate::commands::units::SiteCommandUnit;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    PosTipGroupSyncPayload, PosTipGroupSyncResult, SyncCommand, SyncCommandResult,
    tip_group_outcomes as outcomes, tip_group_reasons as why,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    /// Runs `pos.tip_group_sync` once: the snapshot, or a refusal that writes nothing.
    pub(super) fn pos_tip_group_sync(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a pos.tip_group_sync", PosTipGroupSyncPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        if !c.aggregate_key.is_empty() && c.aggregate_key != PosTipGroupSyncPayload::AGGREGATE_KEY {
            return Ok(self.invalid(c, "AggregateKey must be tip-groups"));
        }
        let mut refused = false;
        let r = self.store.run_once(
            c.command_id,
            &mut |unit: &mut dyn SiteCommandUnit, t: &Ctx| {
                refused = false;
                let tip = unit.tip_group();
                if !tip.tip_group_table_exists(t)? {
                    refused = true;
                    return Err(CommandError::invalid(REFUSED));
                }
                let written = tip.replace_tip_groups(&p.rows, t)?;
                let body = PosTipGroupSyncResult {
                    outcome: outcomes::SYNCED.to_owned(),
                    written: written as i32,
                };
                self.log.info(
                    "Site command {Id} (pos.tip_group_sync) wrote {Count} row(s)",
                    &[Value::from(c.command_id), Value::from(written as i64)],
                );
                Ok(self.applied(c, Some(body.to_element())))
            },
            ctx,
        );
        if refused {
            self.log.warn(
                "Site command {Id} ({Type}) refused: {Reason}",
                &[
                    Value::from(c.command_id),
                    Value::from(c.type_.as_str()),
                    Value::from(why::TABLE_MISSING),
                ],
            );
            return Ok(self.reject(c, why::TABLE_MISSING));
        }
        r
    }
}
