//! The tip and rounding verbs (RT-2107 S5): `order.tip_add` and `order.rounding_set` answer with the check read back
//! inside the command transaction, like a tender. The batches refuse a check that is not open before their first
//! write, so a refusal writes nothing; both are idempotent per command id through the command log (`run_guarded`).

use super::SiteCommandExecutor;
use crate::commands::error::Result;
use crate::contracts::wire::{
    OrderRoundingSetPayload, OrderTipAddPayload, SyncCommand, SyncCommandResult,
};
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    pub(super) fn tip_add(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.tip_add", OrderTipAddPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_tip(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    pub(super) fn rounding_set(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.rounding_set", OrderRoundingSetPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().set_rounding(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                // A cleared adjustment posts no line (trn_seq 0).
                let line = (posted.trn_seq > 0).then_some(posted.trn_seq);
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, line, None)
            },
            ctx,
        )
    }
}
