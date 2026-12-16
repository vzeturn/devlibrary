//! The discount batches (RT-2107 slice 1): bound exactly their free parameters, refuse with the brief's reasons only,
//! and refuse before their first write (a refusal writes nothing).

use dl_decimal::Decimal;
use dl_tds::ParamValue;

use super::sql::{bound, free, param};
use crate::commands::batches_discount as b;
use crate::commands::params as p;
use crate::contracts::wire::{
    OrderDiscountApplyPayload, OrderDiscountRemovePayload, discount_command_reasons as r,
};

fn apply() -> OrderDiscountApplyPayload {
    OrderDiscountApplyPayload {
        rvc_no: 3,
        check_no: 7001,
        target_trn_seq: None,
        dsc_code: "D10".into(),
        percent: None,
        amount: Some(Decimal::from(25_000)),
        reason: None,
        cashier: "clerk-7".into(),
        workstation: Some("WS01".into()),
        state_fingerprint: "cs1:00".into(),
    }
}

fn remove() -> OrderDiscountRemovePayload {
    OrderDiscountRemovePayload {
        rvc_no: 3,
        check_no: 7001,
        trn_seq: 300_000_004,
        cashier: "clerk-7".into(),
        state_fingerprint: "cs1:00".into(),
    }
}

#[test]
fn each_discount_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::discount_apply_parameters(&apply())),
        free(b::DISCOUNT_APPLY, true)
    );
    assert_eq!(
        bound(&p::discount_remove_parameters(&remove())),
        free(b::DISCOUNT_REMOVE, true)
    );
}

#[test]
fn absent_options_bind_as_null_and_the_code_trimmed() {
    let params = p::discount_apply_parameters(&apply());
    assert_eq!(param(&params, "TargetTrnSeq"), &ParamValue::I64(None));
    assert_eq!(param(&params, "Percent"), &ParamValue::Decimal(None));
    assert_eq!(
        param(&params, "Amount"),
        &ParamValue::Decimal(Some(Decimal::from(25_000)))
    );
    assert_eq!(param(&params, "Reason"), &ParamValue::String(None));
    assert_eq!(
        param(&params, "DscCode"),
        &ParamValue::String(Some("D10".into()))
    );
}

/// The quoted reasons a batch refuses with.
fn refusals(sql: &str) -> Vec<&str> {
    sql.match_indices("' AS Reason")
        .filter_map(|(at, _)| {
            let start = sql[..at].rfind('\'')? + 1;
            Some(&sql[start..at])
        })
        .filter(|reason| *reason != "ok")
        .collect()
}

#[test]
fn the_batches_refuse_with_the_brief_reasons_only() {
    let apply = refusals(b::DISCOUNT_APPLY);
    for reason in [
        r::CHECK_NOT_OPEN,
        r::BILL_HAS_PAYMENT,
        r::DISCOUNT_CODE_UNKNOWN,
        r::DISCOUNT_NOT_ALLOWED,
        r::LINE_NOT_FOUND,
        r::LINE_VOIDED,
        r::DISCOUNT_EXCEEDS_LINE,
    ] {
        assert!(apply.contains(&reason), "apply refuses {reason}");
    }
    let remove = refusals(b::DISCOUNT_REMOVE);
    assert_eq!(
        remove,
        [r::CHECK_NOT_OPEN, r::LINE_NOT_FOUND, r::BILL_HAS_PAYMENT]
    );
    let known = [
        r::CHECK_NOT_OPEN,
        r::LINE_NOT_FOUND,
        r::LINE_VOIDED,
        r::DISCOUNT_CODE_UNKNOWN,
        r::DISCOUNT_NOT_ALLOWED,
        r::BILL_HAS_PAYMENT,
        r::DISCOUNT_EXCEEDS_LINE,
    ];
    for reason in apply.iter().chain(&remove) {
        assert!(known.contains(reason), "unknown reason {reason}");
    }
}

#[test]
fn every_refusal_comes_before_the_first_write() {
    for (name, sql, first_write) in [
        ("apply", b::DISCOUNT_APPLY, "INSERT INTO dbo.tmpTrn"),
        ("remove", b::DISCOUNT_REMOVE, "INSERT INTO dbo.VoidTrn"),
    ] {
        let write = sql
            .find(first_write)
            .unwrap_or_else(|| panic!("{name} writes"));
        let last_refusal = sql.rfind("SELECT 1 AS IsOut").unwrap();
        assert!(last_refusal < write, "{name}: a refusal after a write");
        for verb in ["UPDATE dbo.", "DELETE FROM dbo.", "INSERT INTO dbo."] {
            if let Some(at) = sql.find(verb) {
                assert!(at >= write, "{name}: {verb} before the first write");
            }
        }
    }
}

#[test]
fn the_discount_line_is_posted_as_the_close_reads_it() {
    // PostToSmile (batches_folio) reads discounts as TrnCode 110 with ItemCode = DscCode per class: the batch prefers 110,
    // writes the code as ItemCode and one line per class, and recalculates with the vendor procedure.
    let sql = b::DISCOUNT_APPLY;
    assert!(sql.contains("ORDER BY CASE WHEN TrnCode = 110 THEN 0 ELSE 1 END, TrnCode"));
    assert!(sql.contains("LEFT(@DscCode, 30), @DA_Class"));
    assert!(sql.contains("EXEC dbo.UpdateTmpInvoice @CheckNo;"));
    assert!(b::DISCOUNT_REMOVE.contains(
        "UPDATE dbo.tmpTrn SET DscRef = NULL WHERE CheckNo = @CheckNo AND DscRef IN (SELECT TrnSeq FROM @DR_Lines);"
    ));
    // A whole-bill discount is one line per class: the later lines name the first in Rsv1 and a removal takes them all,
    // and only a line whose ItemCode is a DiscountCode is removed.
    assert!(
        sql.contains("CASE WHEN @DA_First IS NULL THEN '' ELSE CAST(@DA_First AS VARCHAR(50)) END")
    );
    assert!(b::DISCOUNT_REMOVE.contains("OR RTRIM(ISNULL(Rsv1, '')) = @DR_RootText"));
    assert!(
        b::DISCOUNT_REMOVE.contains(
            "EXISTS (SELECT 1 FROM dbo.DiscountCode d WHERE d.DscCode = RTRIM(t.ItemCode))"
        )
    );
    assert!(b::DISCOUNT_REMOVE.contains("EXEC dbo.UpdateTmpInvoice @CheckNo;"));
}

#[test]
fn the_heartbeat_advertises_both_verbs_as_order_verbs() {
    let runnable = crate::commands::runnable_order_types();
    for verb in ["order.discount_apply", "order.discount_remove"] {
        assert!(runnable.iter().any(|t| t == verb), "{verb} advertised");
        assert!(
            crate::commands::is_order_verb(verb),
            "{verb} is an order verb"
        );
    }
}

/// RT-2195 gap4: frmCheck.cmdVoid_Click copies a voided line into VoidTrn only when the check was
/// reopened (bReOpen from ReOpenLog) or the line was printed (tmpTrnInfo PToCheck / PToOrder).
#[test]
fn a_removed_discount_is_archived_only_when_printed_or_reopened() {
    let sql = b::DISCOUNT_REMOVE;
    let from = sql.find("INSERT INTO dbo.VoidTrn").unwrap();
    let archive = &sql[from..from + sql[from..].find(';').unwrap()];
    assert!(archive.contains("@DR_Reopened = 1"));
    assert!(archive.contains("i.TrnNo = tmpTrn.TrnSeq AND (i.PToCheck = 1 OR i.PToOrder = 1)"));
    assert!(sql.contains("FROM dbo.ReOpenLog WHERE CheckNo = @CheckNo"));
}

/// RT-3091 (owner 2026-12-15): a code that has no `DiscountDtl` row at all for the outlet applies to every class of every
/// meal period; the class join is only an inner join for a restricted code.
#[test]
fn a_code_without_discount_dtl_rows_is_unrestricted() {
    let sql = b::DISCOUNT_APPLY;
    assert!(sql.contains(
        "DECLARE @DA_Restricted BIT = CASE WHEN EXISTS (SELECT 1 FROM dbo.DiscountDtl WHERE RVC = @RVCNo AND DscCode = @DscCode)"
    ));
    assert!(sql.contains("LEFT JOIN (SELECT x.ClsCode, MAX(x.Rate) AS DtlRate"));
    assert!(sql.contains("WHERE @DA_Restricted = 0 OR d.ClsCode IS NOT NULL"));
    // the code's own percent (DscAmount) stands in for a missing row rate
    assert!(sql.contains(
        "Rate = ISNULL(DtlRate, CASE WHEN @DA_ByAmount = 0 THEN @DA_DscAmount END) / 100"
    ));
    // the restriction check runs before the first write
    let restricted = sql.find("@DA_Restricted BIT").unwrap();
    let first_write = sql.find("INSERT INTO dbo.tmpTrn").unwrap();
    assert!(restricted < first_write);
}
