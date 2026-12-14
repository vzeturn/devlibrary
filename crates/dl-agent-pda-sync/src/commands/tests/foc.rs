//! The FOC batch (RT-2107 slice 6): bound exactly its free parameters, refuses with the contract reasons only, and
//! refuses before its first write (a refusal writes nothing).

use dl_decimal::Decimal;
use dl_tds::ParamValue;

use super::sql::{bound, free, param};
use crate::commands::batches_foc as b;
use crate::commands::params as p;
use crate::contracts::wire::{
    OrderFocSettlePayload, foc_command_reasons as f, money_command_reasons as m,
    order_command_reasons as o,
};

fn foc(note: Option<&str>) -> OrderFocSettlePayload {
    OrderFocSettlePayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        trn_code: 510,
        trn_sub: 1,
        amount: Decimal::from(120_000),
        label: " OFFICE CHECK ".into(),
        note: note.map(str::to_owned),
    }
}

#[test]
fn the_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::foc_settle_parameters(&foc(Some("GM")))),
        free(b::FOC_SETTLE, true)
    );
}

#[test]
fn the_label_is_trimmed_and_an_absent_note_binds_as_empty() {
    let params = p::foc_settle_parameters(&foc(None));
    assert_eq!(
        param(&params, "Label"),
        &ParamValue::String(Some("OFFICE CHECK".into()))
    );
    assert_eq!(
        param(&params, "Note"),
        &ParamValue::String(Some(String::new()))
    );
    assert_eq!(param(&params, "TrnCode"), &ParamValue::I32(Some(510)));
    assert_eq!(param(&params, "TrnSub"), &ParamValue::I32(Some(1)));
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
fn the_batch_refuses_with_the_contract_reasons_only() {
    let mut got = refusals(b::FOC_SETTLE);
    got.sort_unstable();
    got.dedup();
    let mut want = vec![
        o::CHECK_NOT_FOUND,
        o::BILL_NOT_OPEN,
        m::TENDER_LOCKED,
        f::FOC_CODE_INVALID,
        f::FOC_OVER_DUE,
    ];
    want.sort_unstable();
    assert_eq!(got, want);
}

#[test]
fn every_guard_runs_before_the_first_write() {
    let first_write = b::FOC_SETTLE.find("INSERT INTO dbo.tmpTrn").unwrap();
    for reason in [m::TENDER_LOCKED, f::FOC_CODE_INVALID, f::FOC_OVER_DUE] {
        let at = b::FOC_SETTLE.find(&format!("'{reason}'")).unwrap();
        assert!(at < first_write, "{reason} is checked before any write");
    }
    // The GetRVCSeqNumber calls bump the sequence counters, so they come after the guards too.
    assert!(
        b::FOC_SETTLE.find("GetRVCSeqNumber").unwrap()
            > b::FOC_SETTLE.find("'foc_over_due'").unwrap()
    );
}

#[test]
fn the_code_must_be_a_foc_transaction_code_and_the_check_total_is_recalculated() {
    assert!(b::FOC_SETTLE.contains("TrnType = 110"));
    assert!(b::FOC_SETTLE.contains("EXEC dbo.UpdateSUMTmpInvoice @CheckNo"));
    assert!(
        b::FOC_SETTLE.contains("'0'"),
        "the FOC line carries ItemCode 0 like the tender batch"
    );
}
