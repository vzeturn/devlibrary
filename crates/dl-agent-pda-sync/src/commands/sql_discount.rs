//! The discount verbs of [`OrderCommandUnit`](super::units::OrderCommandUnit) on the command's SQL connection and
//! transaction (RT-2107): each batch answers with a status row whose `IsOut` carries the refusal.

use dl_tds::{Param, ParamValue, Results, Row};

use super::batches_discount as b;
use super::error::{CommandError, Result};
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::units::DiscountOutcome;
use crate::contracts::wire::{
    OrderDiscountApplyPayload, OrderDiscountApplyResult, OrderDiscountRemovePayload,
    OrderDiscountRemoveResult,
};
use crate::util::ctx::Ctx;

/// The parameters of [`b::DISCOUNT_APPLY`]: `@Percent`/`@Amount` NULL when absent, `@Amount` in the base currency
/// (the batch scales it by `CurrencyDef.DecDiv` as the tender does).
pub fn discount_apply_parameters(p: &OrderDiscountApplyPayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", p.rvc_no),
        Param::new("CheckNo", p.check_no),
        Param::new("TargetTrnSeq", p.target_trn_seq),
        sql::text_param("DscCode", Some(p.dsc_code.trim())),
        Param::new("Percent", ParamValue::Decimal(p.percent)),
        Param::new("Amount", ParamValue::Decimal(p.amount)),
        sql::text_param("Reason", p.reason.as_deref()),
        sql::text_param("Cashier", Some(&p.cashier)),
    ]
}

/// The parameters of [`b::DISCOUNT_REMOVE`].
pub fn discount_remove_parameters(p: &OrderDiscountRemovePayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", p.rvc_no),
        Param::new("CheckNo", p.check_no),
        Param::new("TrnSeq", p.trn_seq),
        sql::text_param("Cashier", Some(&p.cashier)),
    ]
}

/// The last row of the last result set whose first column is `IsOut` with at least `columns` columns.
fn status_row(r: &Results, columns: usize) -> Option<&Row> {
    let mut status = None;
    for set in r.sets() {
        if sql::first_column_is(set, "IsOut", columns) {
            status = set.rows().last().or(status);
        }
    }
    status
}

fn decimal(row: &Row, i: usize) -> Result<dl_decimal::Decimal> {
    sql::value(row, i).map_or_else(
        || {
            Err(CommandError::invalid(
                "Object cannot be cast from DBNull to other types.",
            ))
        },
        sql::to_decimal,
    )
}

fn reason(row: &Row) -> Result<Option<String>> {
    if sql::int32(row, 0)? == 0 {
        return Ok(None);
    }
    Ok(Some(sql::text(row, 1).unwrap_or_default()))
}

pub(super) fn apply_discount(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderDiscountApplyPayload,
    ctx: &Ctx,
) -> Result<DiscountOutcome<OrderDiscountApplyResult>> {
    let r = sql::query(u.c, b::DISCOUNT_APPLY, &discount_apply_parameters(p), ctx)?;
    let Some(row) = status_row(&r, 5) else {
        return Err(CommandError::invalid(
            "The discount batch returned no status row.",
        ));
    };
    if let Some(why) = reason(row)? {
        return Ok(DiscountOutcome::Refused(why));
    }
    let trn_seq = sql::int64(row, 2)?;
    if trn_seq <= 0 {
        return Err(CommandError::invalid(
            "The discount batch reported success without a line number.",
        ));
    }
    Ok(DiscountOutcome::Done(OrderDiscountApplyResult {
        trn_seq,
        amount: decimal(row, 3)?,
        check_total: decimal(row, 4)?,
    }))
}

pub(super) fn remove_discount(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderDiscountRemovePayload,
    ctx: &Ctx,
) -> Result<DiscountOutcome<OrderDiscountRemoveResult>> {
    let r = sql::query(u.c, b::DISCOUNT_REMOVE, &discount_remove_parameters(p), ctx)?;
    let Some(row) = status_row(&r, 3) else {
        return Err(CommandError::invalid(
            "The discount-remove batch returned no status row.",
        ));
    };
    if let Some(why) = reason(row)? {
        return Ok(DiscountOutcome::Refused(why));
    }
    Ok(DiscountOutcome::Done(OrderDiscountRemoveResult {
        check_total: decimal(row, 2)?,
    }))
}
