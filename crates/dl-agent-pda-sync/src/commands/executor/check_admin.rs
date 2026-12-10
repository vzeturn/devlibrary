//! The bill owner change and the bill lock (RT-2107 gaps 2): `order.check_owner` (POS WIN `cmdChgOpenBy_Click`) and
//! `order.check_lock` (the `CheckOpenLog` protocol of the check screen). Both refuse before the first write: an
//! unknown or closed check (`check_not_found`, `bill_not_open`; a release also works on a closed check), a new owner
//! who is no active cashier (`owner_unknown`) and a bill another cashier holds (`check_held`, a `force` overrides it).

use super::SiteCommandExecutor;
use crate::commands::error::Result;
use crate::commands::units::{CheckLockOutcome, CheckOwnerOutcome, SiteCommandUnit};
use crate::contracts::wire::{
    OrderCheckLockPayload, OrderCheckOwnerPayload, SyncCommand, SyncCommandResult,
    check_lock_modes, order_command_reasons as order,
};
use crate::util::ctx::Ctx;

/// `check_not_found` or `bill_not_open` for a check the batch found not open.
fn not_open_reason(
    unit: &mut dyn SiteCommandUnit,
    rvc_no: i32,
    check_no: i64,
    ctx: &Ctx,
) -> Result<&'static str> {
    Ok(
        if unit.orders().check_status(rvc_no, check_no, ctx)?.is_none() {
            order::CHECK_NOT_FOUND
        } else {
            order::BILL_NOT_OPEN
        },
    )
}

impl SiteCommandExecutor {
    pub(super) fn check_owner(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_owner", OrderCheckOwnerPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                match unit.orders().change_check_owner(&p, t)? {
                    CheckOwnerOutcome::Done => {}
                    CheckOwnerOutcome::OwnerUnknown => {
                        return Ok(self.reject(c, order::OWNER_UNKNOWN));
                    }
                    CheckOwnerOutcome::NotOpen => {
                        let why = not_open_reason(unit, p.rvc_no, p.check_no, t)?;
                        return Ok(self.reject(c, why));
                    }
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    pub(super) fn check_lock(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_lock", OrderCheckLockPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                match unit.orders().check_lock(&p, t)? {
                    CheckLockOutcome::Done => {}
                    CheckLockOutcome::Held(_) => return Ok(self.reject(c, order::CHECK_HELD)),
                    CheckLockOutcome::NotOpen => {
                        let why = not_open_reason(unit, p.rvc_no, p.check_no, t)?;
                        return Ok(self.reject(c, why));
                    }
                }
                debug_assert!(check_lock_modes::ALL.contains(&p.mode.as_str()));
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }
}
