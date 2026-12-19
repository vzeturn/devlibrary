//! The RT-2107 POS verbs after `order.foc_settle` on the command's SQL connection and transaction: gift card tender,
//! foreign currency tender, deposit settle and the member points read. Each batch answers with a status row whose
//! `IsOut` carries the refusal (`sql_money`).

use dl_decimal::Decimal;
use dl_tds::Param;

use super::batches_pos_verbs as b;
use super::error::{CommandError, Result};
use super::sql;
use super::sql_money::{decimal, status_row};
use super::sql_store::SqlSiteCommandUnit;
use super::units::OrderPostOutcome;
use crate::contracts::wire::{
    MemberPointsBalancePayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderGiftcardTenderPayload, OrderTenderDepositPayload,
};
use crate::util::ctx::Ctx;

fn order_keys(rvc_no: i32, check_no: i64, cashier: &str) -> Vec<Param> {
    vec![
        Param::new("RVCNo", rvc_no),
        Param::new("CheckNo", check_no),
        sql::text_param("Cashier", Some(cashier)),
    ]
}

/// The parameters of [`b::GIFTCARD_TENDER`]: the amount in the base currency, the note as given ('' when none).
pub fn giftcard_tender_parameters(p: &OrderGiftcardTenderPayload) -> Vec<Param> {
    let mut v = order_keys(p.rvc_no, p.check_no, &p.cashier);
    v.push(sql::text_param("CardID", Some(p.card_id.trim())));
    v.push(sql::money_param("Amount", p.amount));
    v.push(sql::text_param(
        "Note",
        Some(p.note.as_deref().map_or("", str::trim)),
    ));
    v
}

/// The parameters of [`b::TENDER_DEPOSIT`]: the amount in the base currency, the reference as given ('' when none)
/// and the cloud's settlement code when it sent one.
pub fn deposit_tender_parameters(p: &OrderTenderDepositPayload) -> Vec<Param> {
    let mut v = order_keys(p.rvc_no, p.check_no, &p.cashier);
    v.push(sql::money_param("Amount", p.amount));
    v.push(sql::text_param(
        "Reference",
        Some(p.reference.as_deref().map_or("", str::trim)),
    ));
    v.push(Param::new("CfgTrnCode", p.trn_code));
    v.push(Param::new("CfgTrnSub", p.trn_sub));
    v
}

/// The parameters of [`b::CURRENCY_TENDER`]: base amounts in the base currency, the foreign amount in `cr_code`.
pub fn currency_tender_parameters(p: &OrderCurrencyTenderPayload) -> Vec<Param> {
    let mut v = order_keys(p.rvc_no, p.check_no, &p.cashier);
    v.push(sql::money_param("PayBase", p.pay_base));
    v.push(sql::money_param("BaseCash", p.base_cash));
    v.push(Param::new("CrCode", p.cr_code));
    v.push(sql::money_param("ForeignAmount", p.foreign_amount));
    v.push(sql::money_param("ForeignBase", p.foreign_base));
    v.push(sql::money_param("ChangeBase", p.change_base));
    v.push(Param::new("CapToDue", i32::from(p.cap_to_due)));
    v
}

/// The parameters of [`b::DEPOSIT_SETTLE`].
pub fn deposit_settle_parameters(p: &OrderDepositSettlePayload) -> Vec<Param> {
    let mut v = order_keys(p.rvc_no, p.check_no, &p.cashier);
    v.push(sql::text_param("CardID", Some(p.card_id.trim())));
    v
}

/// The parameters of [`b::POINTS_BALANCE`].
pub fn member_points_parameters(p: &MemberPointsBalancePayload) -> Vec<Param> {
    vec![sql::text_param("MemberID", Some(p.member_id.trim()))]
}

fn post(
    u: &mut SqlSiteCommandUnit<'_>,
    batch: &str,
    params: &[Param],
    what: &str,
    zero_ok: bool,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    let r = sql::query(u.c, batch, params, ctx)?;
    let Some(row) = status_row(&r, 3)? else {
        return Err(CommandError::invalid(format!(
            "The {what} batch returned no status row."
        )));
    };
    if row.is_out != 0 {
        return Ok(OrderPostOutcome::refused(&row.reason));
    }
    let trn_seq = sql::int64(row.values, 2)?;
    if trn_seq > 0 || zero_ok {
        Ok(OrderPostOutcome::posted(trn_seq))
    } else {
        Err(CommandError::invalid(format!(
            "The {what} batch reported success without a line number."
        )))
    }
}

pub(super) fn add_deposit_tender(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderTenderDepositPayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    post(
        u,
        b::TENDER_DEPOSIT,
        &deposit_tender_parameters(p),
        "order.tender_deposit",
        false,
        ctx,
    )
}

pub(super) fn add_giftcard(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderGiftcardTenderPayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    post(
        u,
        b::GIFTCARD_TENDER,
        &giftcard_tender_parameters(p),
        "gift card",
        false,
        ctx,
    )
}

pub(super) fn add_currency(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderCurrencyTenderPayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    post(
        u,
        b::CURRENCY_TENDER,
        &currency_tender_parameters(p),
        "currency tender",
        false,
        ctx,
    )
}

pub(super) fn settle_deposit(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderDepositSettlePayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    post(
        u,
        b::DEPOSIT_SETTLE,
        &deposit_settle_parameters(p),
        "deposit",
        true,
        ctx,
    )
}

/// The member's point balance, or the refusal reason.
pub(super) fn member_points(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &MemberPointsBalancePayload,
    ctx: &Ctx,
) -> Result<std::result::Result<Decimal, String>> {
    let r = sql::query(u.c, b::POINTS_BALANCE, &member_points_parameters(p), ctx)?;
    let Some(row) = status_row(&r, 3)? else {
        return Err(CommandError::invalid(
            "The points batch returned no status row.",
        ));
    };
    if row.is_out != 0 {
        return Ok(Err(row.reason));
    }
    Ok(Ok(decimal(&row, 2)?))
}
