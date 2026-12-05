//! The discount verbs (RT-2107 slice 1): `order.discount_apply` and `order.discount_remove`. The check must be open
//! and still in the state the user saw (`state_fingerprint`, the `cs1:` scheme of the envelope's `expected_hash`,
//! compared inside the command transaction); the batch refuses everything else before its first write, so a refusal
//! writes nothing. Idempotent per command id through the command log (`run_guarded`).

use super::SiteCommandExecutor;
use crate::commands::error::Result;
use crate::commands::units::{DiscountOutcome, SiteCommandUnit};
use crate::contracts::WireJson;
use crate::contracts::wire::{
    CheckStateFingerprint, OrderDiscountApplyPayload, OrderDiscountRemovePayload, SyncCommand,
    SyncCommandResult, discount_command_reasons as r,
};
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    /// The refusal of a check that is not open or no longer what the user saw; `None` to go on.
    fn discount_guard(
        &self,
        unit: &mut dyn SiteCommandUnit,
        rvc_no: i32,
        check_no: i64,
        fingerprint: &str,
        ctx: &Ctx,
    ) -> Result<Option<&'static str>> {
        if unit.orders().check_status(rvc_no, check_no, ctx)? != Some(1) {
            return Ok(Some(r::CHECK_NOT_OPEN));
        }
        let actual = unit.check_fingerprint(check_no, ctx)?;
        if !CheckStateFingerprint::matches(Some(fingerprint.trim()), actual.as_deref()) {
            return Ok(Some(r::STATE_CHANGED));
        }
        Ok(None)
    }

    pub(super) fn discount_apply(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.discount_apply",
            OrderDiscountApplyPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if let Some(reason) =
                    self.discount_guard(unit, p.rvc_no, p.check_no, &p.state_fingerprint, t)?
                {
                    return Ok(self.reject(c, reason));
                }
                Ok(match unit.orders().apply_discount(&p, t)? {
                    DiscountOutcome::Done(result) => self.applied(c, Some(result.to_element())),
                    DiscountOutcome::Refused(reason) => self.reject(c, &reason),
                })
            },
            ctx,
        )
    }

    pub(super) fn discount_remove(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.discount_remove",
            OrderDiscountRemovePayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if let Some(reason) =
                    self.discount_guard(unit, p.rvc_no, p.check_no, &p.state_fingerprint, t)?
                {
                    return Ok(self.reject(c, reason));
                }
                Ok(match unit.orders().remove_discount(&p, t)? {
                    DiscountOutcome::Done(result) => self.applied(c, Some(result.to_element())),
                    DiscountOutcome::Refused(reason) => self.reject(c, &reason),
                })
            },
            ctx,
        )
    }
}
