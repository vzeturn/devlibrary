//! The tip and rounding batches (RT-2107 S5): bound exactly their free parameters, refuse before their first write
//! (a refusal writes nothing) and write the TrnCode 800 / 810 lines the cloud's `AddTipAsync` /
//! `SetRoundingAdjustmentAsync` write.

use dl_decimal::Decimal;
use dl_tds::ParamValue;

use super::sql::{bound, free};
use crate::commands::batches_other_pay as b;
use crate::commands::params as p;
use crate::contracts::wire::{OrderRoundingSetPayload, OrderTipAddPayload};

fn tip() -> OrderTipAddPayload {
    OrderTipAddPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        amount: Decimal::from(50_000),
    }
}

fn round(amount: Option<Decimal>) -> OrderRoundingSetPayload {
    OrderRoundingSetPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        amount,
    }
}

fn value<'a>(params: &'a [dl_tds::Param], name: &str) -> &'a ParamValue {
    params
        .iter()
        .find(|p| p.name() == name)
        .unwrap_or_else(|| panic!("no @{name}"))
        .value()
}

fn at(sql: &str, needle: &str) -> usize {
    sql.find(needle)
        .unwrap_or_else(|| panic!("no {needle:?} in the batch"))
}

#[test]
fn each_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::tip_add_parameters(&tip())),
        free(b::TIP_ADD, true)
    );
    assert_eq!(
        bound(&p::rounding_set_parameters(&round(Some(Decimal::from(
            300
        ))))),
        free(b::ROUNDING_SET, true)
    );
}

#[test]
fn the_amounts_bind_in_the_base_currency_and_a_cleared_rounding_binds_null() {
    let params = p::tip_add_parameters(&tip());
    assert_eq!(
        value(&params, "Amount"),
        &ParamValue::Decimal(Some("50000.0000".parse().unwrap()))
    );
    assert_eq!(
        value(&params, "Cashier"),
        &ParamValue::String(Some("clerk-7".into()))
    );
    let cleared = p::rounding_set_parameters(&round(None));
    assert_eq!(value(&cleared, "Amount"), &ParamValue::Decimal(None));
    let set = p::rounding_set_parameters(&round(Some(Decimal::from(-300))));
    assert_eq!(
        value(&set, "Amount"),
        &ParamValue::Decimal(Some(Decimal::from(-300)))
    );
}

#[test]
fn both_batches_refuse_before_their_first_write() {
    for (name, sql) in [("tip", b::TIP_ADD), ("rounding", b::ROUNDING_SET)] {
        let write = at(sql, "INSERT INTO dbo.tmpTrn");
        for reason in ["'check_not_found'", "'bill_not_open'"] {
            assert!(
                at(sql, reason) < write,
                "{name}: {reason} comes after a write"
            );
        }
        // The open-check row is locked first, so two cashiers never interleave.
        assert!(
            at(sql, "WITH (UPDLOCK, HOLDLOCK)") < at(sql, "'check_not_found'"),
            "{name}"
        );
        assert!(
            sql.contains("EXEC dbo.UpdateTmpInvoice @CheckNo;"),
            "{name}"
        );
    }
    let tip_sql = b::TIP_ADD;
    assert!(at(tip_sql, "'tender_not_configured'") < at(tip_sql, "INSERT INTO dbo.tmpTrn"));
    assert!(at(tip_sql, "'invalid_amount'") < at(tip_sql, "INSERT INTO dbo.tmpTrn"));
    let round_sql = b::ROUNDING_SET;
    assert!(at(round_sql, "'tender_not_configured'") < at(round_sql, "DELETE FROM dbo.tmpTrn"));
}

#[test]
fn the_tip_is_one_positive_800_line_and_the_rounding_the_single_negative_810_line() {
    let tip_sql = b::TIP_ADD;
    assert!(tip_sql.contains("WHERE TrnCode = 800"));
    assert!(tip_sql.contains("800, 0,\n     'TIP', 'Tip'"));
    assert!(tip_sql.contains("@TP_Amount NUMERIC(16,0) = ROUND(@Amount * @TP_BaseDecDiv, 0)"));
    assert!(!tip_sql.contains("tmpPayment"), "a tip is not a tender");
    assert!(!tip_sql.contains("DELETE"), "a tip adds, it never replaces");

    let round_sql = b::ROUNDING_SET;
    assert!(round_sql.contains("WHERE TrnCode = 810"));
    assert!(round_sql.contains(
        "DELETE FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode = 810;"
    ));
    assert!(round_sql.contains("DECLARE @RS_Amount NUMERIC(16,0) = -@RS_Adjust;"));
    assert!(round_sql.contains("810, 0,\n         '0', 'Rounding Adjust'"));
    // The old line goes first, a zero adjustment writes nothing else.
    assert!(at(round_sql, "DELETE FROM dbo.tmpTrn") < at(round_sql, "INSERT INTO dbo.tmpTrn"));
    assert!(at(round_sql, "IF @RS_Adjust <> 0\nBEGIN") > at(round_sql, "DELETE FROM dbo.tmpTrn"));
}
