//! The money verbs (`SiteCommandExecutor.Money.cs`, ADR 0174, RT-1297): tender add and
//! remove answer with the check read inside the command transaction like the order verbs;
//! the close answers with the closed bill, since the check has left the open checks. A
//! refusal writes nothing and is logged.

use dl_json::{Map, Value as Json};

use super::SiteCommandExecutor;
use crate::commands::error::{CommandError, Result};
use crate::commands::units::FolioReversal;
use crate::config::codes;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    CommandStatus, OrderCheckClosePayload, OrderCheckReopenPayload, OrderCheckReopenResult,
    OrderCheckVoidClosedPayload, OrderCheckVoidClosedResult, OrderFocSettlePayload,
    OrderRoomChargePayload, OrderTenderAddPayload, OrderTenderRemovePayload, SyncCommand,
    SyncCommandResult, site_event_levels,
};
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    pub(super) fn tender_add(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.tender_add", OrderTenderAddPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_tender(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    /// `order.foc_settle` (RT-2107 S6): one FOC tender line; the store refuses a code that is not a FOC code, an
    /// amount above what the check owes and a locked tender, with nothing written.
    pub(super) fn foc_settle(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.foc_settle", OrderFocSettlePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_foc(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    pub(super) fn room_charge(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.room_charge", OrderRoomChargePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_room_charge(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    pub(super) fn tender_remove(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.tender_remove",
            OrderTenderRemovePayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if let Some(reason) = unit.orders().remove_tender(&p, t)? {
                    return Ok(self.reject(c, &reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    pub(super) fn check_close(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_close", OrderCheckClosePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let outcome = unit.orders().close_check(&p, t)?;
                if let Some(reason) = &outcome.reason {
                    return Ok(self.reject(c, reason));
                }
                let Some(closed) = outcome.closed else {
                    return Err(CommandError::invalid(
                        "The close outcome has neither a bill nor a reason.",
                    ));
                };
                Ok(self.applied(c, Some(closed.to_element())))
            },
            ctx,
        )
    }

    /// `order.check_reopen` (RT-1766 S085): no fingerprint guard applies (the check is
    /// closed, so it has none); the batch refuses an open or unknown bill and a folio it
    /// cannot reverse (`folio_reverse_required`) with nothing written. The site event is
    /// reported once, by the run that applied it (a replay answers from the log).
    pub(super) fn check_reopen(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_reopen", OrderCheckReopenPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let mut done: Option<FolioReversal> = None;
        let result = self.run_guarded(
            c,
            &mut |unit, t| {
                let outcome = unit.orders().reopen_check(&p, t)?;
                if let Some(reason) = &outcome.reason {
                    return Ok(self.reject(c, reason));
                }
                let Some(reversal) = outcome.reversal else {
                    return Err(CommandError::invalid(
                        "The reopen outcome has neither a reversal nor a reason.",
                    ));
                };
                let Some(check) = unit.orders().read_check(p.rvc_no, p.check_no, t)? else {
                    return Err(CommandError::invalid(format!(
                        "Check {} of RVC {} is not open after its own reopen.",
                        p.check_no, p.rvc_no
                    )));
                };
                let answer = OrderCheckReopenResult {
                    check,
                    folio_reversed: reversal.folio_reversed,
                    folio_num: reversal.folio_num,
                    reversed_lines: reversal.reversed_lines,
                    reversed_amount: reversal.reversed_amount,
                };
                done = Some(reversal);
                Ok(self.applied(c, Some(answer.to_element())))
            },
            ctx,
        )?;
        if let Some(r) = done.filter(|_| result.status == CommandStatus::Applied) {
            self.report_reopen(c, &p, &r);
        }
        Ok(result)
    }

    /// `order.check_void_closed` (RT-2107): POS WIN's void of a closed check in one store transaction. No fingerprint guard
    /// applies (the check is closed); the batch refuses an open or unknown bill, a cashier without `PT_ReOpen`/`PT_CanVoid`,
    /// a side effect it cannot replay and a folio it cannot reverse, with nothing written. The site event is reported once,
    /// by the run that applied it (a replay answers from the log).
    pub(super) fn check_void_closed(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.check_void_closed",
            OrderCheckVoidClosedPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let mut done: Option<OrderCheckVoidClosedResult> = None;
        let result = self.run_guarded(
            c,
            &mut |unit, t| {
                let outcome = unit.orders().void_closed_check(&p, t)?;
                if let Some(reason) = &outcome.reason {
                    return Ok(self.reject(c, reason));
                }
                let Some(answer) = outcome.result else {
                    return Err(CommandError::invalid(
                        "The closed-bill void outcome has neither a result nor a reason.",
                    ));
                };
                let applied = self.applied(c, Some(answer.to_element()));
                done = Some(answer);
                Ok(applied)
            },
            ctx,
        )?;
        if let Some(r) = done.filter(|_| result.status == CommandStatus::Applied) {
            self.report_void_closed(c, &r);
        }
        Ok(result)
    }

    /// One site event per applied closed-bill void: ids and counts only (the amounts stay in the cloud audit row).
    fn report_void_closed(&self, c: &SyncCommand, r: &OrderCheckVoidClosedResult) {
        let mut detail = Map::new();
        detail.insert(
            "command_id".to_owned(),
            Json::from(c.command_id.to_string()),
        );
        detail.insert("rvc_no".to_owned(), Json::from(i64::from(r.rvc_no)));
        detail.insert("check_no".to_owned(), Json::from(r.check_no));
        detail.insert(
            "voided_lines".to_owned(),
            Json::from(i64::from(r.voided_lines)),
        );
        detail.insert("folio_reversed".to_owned(), Json::from(r.folio_reversed));
        let (code, message) = if r.folio_reversed {
            (
                codes::CHECK_VOID_CLOSED_FO_REVERSE,
                "A closed bill was voided and its front-office posting reversed",
            )
        } else {
            (
                codes::CHECK_VOID_CLOSED,
                "A closed bill was voided (no front-office posting)",
            )
        };
        self.events
            .report(site_event_levels::INFO, code, message, Some(detail));
    }

    /// One site event per applied reopen: ids and counts only, never an amount, a room or
    /// a folio number (those stay in the cloud audit row).
    fn report_reopen(&self, c: &SyncCommand, p: &OrderCheckReopenPayload, r: &FolioReversal) {
        let mut detail = Map::new();
        detail.insert(
            "command_id".to_owned(),
            Json::from(c.command_id.to_string()),
        );
        detail.insert("rvc_no".to_owned(), Json::from(i64::from(p.rvc_no)));
        detail.insert("check_no".to_owned(), Json::from(p.check_no));
        detail.insert("folio_reversed".to_owned(), Json::from(r.folio_reversed));
        detail.insert(
            "reversed_lines".to_owned(),
            Json::from(i64::from(r.reversed_lines)),
        );
        let (code, message) = if r.folio_reversed {
            (
                codes::CHECK_REOPEN_FO_REVERSE,
                "A closed bill was reopened and its front-office posting reversed",
            )
        } else {
            (
                codes::CHECK_REOPEN,
                "A closed bill was reopened (no front-office posting)",
            )
        };
        self.events
            .report(site_event_levels::INFO, code, message, Some(detail));
    }
}
