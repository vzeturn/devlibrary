//! The RT-2107 POS verbs after `order.foc_settle`: gift card tender, foreign currency tender, deposit settle (order
//! verbs answering with the check read in the command transaction) and the member points read. A refusal writes
//! nothing and is logged.

use dl_json::{Map, Value as Json};

use super::SiteCommandExecutor;
use crate::commands::error::Result;
use crate::contracts::wire::{
    MemberPointsBalancePayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderGiftcardTenderPayload, OrderTenderDepositPayload, OrderTenderForeignPayload,
    OrderTenderGiftcardPayload, SyncCommand, SyncCommandResult,
};
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    /// `order.giftcard_tender`: one 720 tender line paid from the card account.
    pub(super) fn giftcard_tender(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.giftcard_tender",
            OrderGiftcardTenderPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.post_giftcard(c, &p, ctx)
    }

    /// `order.tender_giftcard` (RT-3818, the cloud's name): the same posting as `order.giftcard_tender` (one 720 tender
    /// line, the card balance drawn down by a MoneyCardTrn 301; an amount above the card balance is refused, nothing written).
    pub(super) fn tender_giftcard(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.tender_giftcard",
            OrderTenderGiftcardPayload::problem,
        ) {
            Ok(p) => p.to_giftcard_tender(),
            Err(r) => return Ok(*r),
        };
        self.post_giftcard(c, &p, ctx)
    }

    fn post_giftcard(
        &self,
        c: &SyncCommand,
        p: &OrderGiftcardTenderPayload,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_giftcard(p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    /// `order.tender_deposit` (RT-3816): one deposit tender line on the check.
    pub(super) fn deposit_tender(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.tender_deposit",
            OrderTenderDepositPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_deposit_tender(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    /// `order.currency_tender`: the cash line with one payment row per currency.
    pub(super) fn currency_tender(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.currency_tender",
            OrderCurrencyTenderPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.post_currency(c, &p, ctx, |r| r)
    }

    /// `order.tender_foreign` (RT-3599, the cloud's name): the same posting as `order.currency_tender` with no base
    /// cash; the refusals carry the cloud's reasons (`fx_command_reasons`).
    pub(super) fn tender_foreign(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.tender_foreign",
            OrderTenderForeignPayload::problem,
        ) {
            Ok(p) => p.to_currency_tender(),
            Err(r) => return Ok(*r),
        };
        self.post_currency(c, &p, ctx, |r| match r {
            "currency_unknown" => "currency_not_found",
            "tender_over_due" => "fx_over_due",
            "tender_unbalanced" => "fx_change_invalid",
            other => other,
        })
    }

    fn post_currency(
        &self,
        c: &SyncCommand,
        p: &OrderCurrencyTenderPayload,
        ctx: &Ctx,
        reason_of: impl Fn(&str) -> &str,
    ) -> Result<SyncCommandResult> {
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().add_currency(p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason_of(reason)));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    /// `order.deposit_settle`: the deposit taken or released; `trn_seq` is 0 when it already matched.
    pub(super) fn deposit_settle(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.deposit_settle",
            OrderDepositSettlePayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let posted = unit.orders().settle_deposit(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                let seq = (posted.trn_seq > 0).then_some(posted.trn_seq);
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, seq, None)
            },
            ctx,
        )
    }

    /// `member.points_balance`: the point balance of a member, nothing written.
    pub(super) fn points_balance(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "a member.points_balance",
            MemberPointsBalancePayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| match unit.orders().member_points(&p, t)? {
                Err(reason) => Ok(self.reject(c, &reason)),
                Ok(points) => {
                    let mut detail = Map::new();
                    detail.insert("member_id".to_owned(), Json::from(p.member_id.trim()));
                    detail.insert("points".to_owned(), Json::from(points.to_string()));
                    Ok(self.applied(c, Some(Json::Object(detail))))
                }
            },
            ctx,
        )
    }
}
