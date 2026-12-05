//! The tip and rounding verbs on the command's SQL connection and transaction (RT-2107 S5): each batch of
//! [`super::batches_other_pay`] answers with a status row `IsOut, Reason, TrnSeq` whose `IsOut` carries the refusal.

use dl_tds::{Param, Results};

use super::batches_other_pay as b;
use super::error::{CommandError, Result};
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::units::OrderPostOutcome;
use crate::contracts::wire::{OrderRoundingSetPayload, OrderTipAddPayload};
use crate::util::ctx::Ctx;

fn common(rvc_no: i32, check_no: i64, cashier: &str) -> Vec<Param> {
    vec![
        Param::new("RVCNo", rvc_no),
        Param::new("CheckNo", check_no),
        sql::text_param("Cashier", Some(cashier)),
    ]
}

/// The parameters of [`b::TIP_ADD`]: `@Amount` in the base currency (the batch scales it by `CurrencyDef.DecDiv`).
pub fn tip_add_parameters(p: &OrderTipAddPayload) -> Vec<Param> {
    let mut v = common(p.rvc_no, p.check_no, &p.cashier);
    v.push(sql::money_param("Amount", p.amount));
    v
}

/// The parameters of [`b::ROUNDING_SET`]: `@Amount` NULL clears the line.
pub fn rounding_set_parameters(p: &OrderRoundingSetPayload) -> Vec<Param> {
    let mut v = common(p.rvc_no, p.check_no, &p.cashier);
    v.push(Param::new("Amount", dl_tds::ParamValue::Decimal(p.amount)));
    v
}

/// The status row `(IsOut, Reason, TrnSeq)`: the last row of the last result set whose first column is `IsOut`.
fn status(r: &Results, what: &str) -> Result<(i32, String, i64)> {
    let mut found = None;
    for set in r.sets() {
        if !sql::first_column_is(set, "IsOut", 3) {
            continue;
        }
        for row in set.rows() {
            found = Some((
                sql::int32(row, 0)?,
                sql::text(row, 1).unwrap_or_default(),
                sql::int64(row, 2)?,
            ));
        }
    }
    found.ok_or_else(|| CommandError::invalid(format!("The {what} batch returned no status row.")))
}

/// `order.tip_add`: the tip line, or the refusal.
pub(super) fn tip_add(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderTipAddPayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    let r = sql::query(u.c, b::TIP_ADD, &tip_add_parameters(p), ctx)?;
    let (is_out, reason, trn_seq) = status(&r, "tip")?;
    if is_out != 0 {
        return Ok(OrderPostOutcome::refused(&reason));
    }
    if trn_seq > 0 {
        Ok(OrderPostOutcome::posted(trn_seq))
    } else {
        Err(CommandError::invalid(
            "The tip batch reported success without a line number.",
        ))
    }
}

/// `order.rounding_set`: the new 810 line (`trn_seq` > 0), the cleared line (0), or the refusal.
pub(super) fn rounding_set(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderRoundingSetPayload,
    ctx: &Ctx,
) -> Result<OrderPostOutcome> {
    let r = sql::query(u.c, b::ROUNDING_SET, &rounding_set_parameters(p), ctx)?;
    let (is_out, reason, trn_seq) = status(&r, "rounding")?;
    if is_out != 0 {
        return Ok(OrderPostOutcome::refused(&reason));
    }
    Ok(OrderPostOutcome::posted(trn_seq))
}
