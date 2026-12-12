//! The RT-2107 POS verb batches (gift card, foreign currency, deposit, points): each is bound exactly its free
//! parameters, refuses with the documented reasons only, and refuses before its first write.

use dl_decimal::Decimal;
use dl_tds::ParamValue;

use super::sql::{bound, free, param};
use crate::commands::batches_pos_verbs as b;
use crate::commands::params as p;
use crate::contracts::wire::{
    MemberPointsBalancePayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderGiftcardTenderPayload, money_command_reasons as m, order_command_reasons as o,
    pos_verb_reasons as v,
};

fn gift() -> OrderGiftcardTenderPayload {
    OrderGiftcardTenderPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        card_id: " GC0001 ".into(),
        amount: Decimal::from(50_000),
        note: None,
    }
}

fn currency() -> OrderCurrencyTenderPayload {
    OrderCurrencyTenderPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        pay_base: Decimal::from(250_000),
        base_cash: Decimal::from(100_000),
        cr_code: 2,
        foreign_amount: Decimal::from(10),
        foreign_base: Decimal::from(160_000),
        change_base: Decimal::from(10_000),
    }
}

fn deposit() -> OrderDepositSettlePayload {
    OrderDepositSettlePayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        card_id: "GC0001".into(),
    }
}

/// The quoted reasons a batch refuses with.
fn refusals(sql: &str) -> Vec<&str> {
    let mut got: Vec<&str> = sql
        .match_indices("' AS Reason")
        .filter_map(|(at, _)| {
            let start = sql[..at].rfind('\'')? + 1;
            Some(&sql[start..at])
        })
        .filter(|reason| *reason != "ok")
        .collect();
    got.sort_unstable();
    got.dedup();
    got
}

fn sorted(mut v: Vec<&'static str>) -> Vec<&'static str> {
    v.sort_unstable();
    v
}

/// Every refusal appears before the first INSERT/UPDATE of the batch.
fn guards_before_writes(sql: &str, reasons: &[&str]) {
    let first_write = ["INSERT INTO dbo.", "UPDATE dbo."]
        .iter()
        .filter_map(|w| sql.find(w))
        .min()
        .unwrap();
    for reason in reasons {
        let at = sql.find(&format!("'{reason}'")).unwrap();
        assert!(at < first_write, "{reason} is checked after a write");
    }
}

#[test]
fn every_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::giftcard_tender_parameters(&gift())),
        free(b::GIFTCARD_TENDER, true)
    );
    assert_eq!(
        bound(&p::currency_tender_parameters(&currency())),
        free(b::CURRENCY_TENDER, true)
    );
    assert_eq!(
        bound(&p::deposit_settle_parameters(&deposit())),
        free(b::DEPOSIT_SETTLE, true)
    );
    let pts = MemberPointsBalancePayload {
        member_id: "M1".into(),
    };
    assert_eq!(
        bound(&p::member_points_parameters(&pts)),
        free(b::POINTS_BALANCE, true)
    );
}

#[test]
fn the_card_and_note_are_trimmed_and_the_amount_is_money() {
    let params = p::giftcard_tender_parameters(&gift());
    assert_eq!(
        param(&params, "CardID"),
        &ParamValue::String(Some("GC0001".into()))
    );
    assert_eq!(
        param(&params, "Note"),
        &ParamValue::String(Some(String::new()))
    );
    assert!(matches!(
        param(&params, "Amount"),
        ParamValue::Decimal(Some(_))
    ));
    let cur = p::currency_tender_parameters(&currency());
    assert_eq!(param(&cur, "CrCode"), &ParamValue::I32(Some(2)));
}

#[test]
fn the_gift_card_batch_refuses_with_the_documented_reasons_only() {
    assert_eq!(
        refusals(b::GIFTCARD_TENDER),
        sorted(vec![
            o::CHECK_NOT_FOUND,
            o::BILL_NOT_OPEN,
            m::TENDER_LOCKED,
            v::GIFTCARD_IS_ROOM,
            v::GIFTCARD_NO_BALANCE,
            v::GIFTCARD_INSUFFICIENT,
            v::GIFTCARD_OVER_DUE,
            "moneycard_not_found",
            "moneycard_not_active",
        ])
    );
}

#[test]
fn the_currency_batch_refuses_with_the_documented_reasons_only() {
    assert_eq!(
        refusals(b::CURRENCY_TENDER),
        sorted(vec![
            o::CHECK_NOT_FOUND,
            o::BILL_NOT_OPEN,
            m::TENDER_LOCKED,
            v::CURRENCY_UNKNOWN,
            v::TENDER_UNBALANCED,
            v::TENDER_OVER_DUE,
            "tender_not_configured",
        ])
    );
}

#[test]
fn the_deposit_and_points_batches_refuse_with_the_documented_reasons_only() {
    assert_eq!(
        refusals(b::DEPOSIT_SETTLE),
        sorted(vec![
            o::CHECK_NOT_FOUND,
            o::BILL_NOT_OPEN,
            v::CARD_UNDER_LIMIT,
            "moneycard_not_found",
            "moneycard_not_active",
        ])
    );
    assert_eq!(
        refusals(b::POINTS_BALANCE),
        sorted(vec!["member_not_found", "member_points_unavailable"])
    );
}

#[test]
fn every_guard_runs_before_the_first_write() {
    guards_before_writes(
        b::GIFTCARD_TENDER,
        &[
            m::TENDER_LOCKED,
            v::GIFTCARD_NO_BALANCE,
            v::GIFTCARD_INSUFFICIENT,
            v::GIFTCARD_OVER_DUE,
            "moneycard_not_active",
        ],
    );
    guards_before_writes(
        b::CURRENCY_TENDER,
        &[
            m::TENDER_LOCKED,
            v::CURRENCY_UNKNOWN,
            v::TENDER_UNBALANCED,
            v::TENDER_OVER_DUE,
        ],
    );
    guards_before_writes(
        b::DEPOSIT_SETTLE,
        &[v::CARD_UNDER_LIMIT, "moneycard_not_active"],
    );
    assert!(!b::POINTS_BALANCE.contains("INSERT") && !b::POINTS_BALANCE.contains("UPDATE"));
}

#[test]
fn the_batches_write_the_spec_rows() {
    assert!(b::GIFTCARD_TENDER.contains("(301, @RVCNo"));
    assert!(b::GIFTCARD_TENDER.contains("720, 0,"));
    assert!(b::GIFTCARD_TENDER.contains("MCardCOZeroBal"));
    assert!(b::DEPOSIT_SETTLE.contains("304"));
    assert!(b::DEPOSIT_SETTLE.contains("'Deposit Release'"));
    assert!(b::CURRENCY_TENDER.contains("200, 1,"));
    assert!(b::CURRENCY_TENDER.contains("210, 1,"));
    for sql in [b::GIFTCARD_TENDER, b::CURRENCY_TENDER, b::DEPOSIT_SETTLE] {
        assert!(sql.contains("GetRVCSeqNumber") || sql.contains("SCOPE_IDENTITY"));
    }
    for sql in [b::GIFTCARD_TENDER, b::CURRENCY_TENDER] {
        assert!(sql.contains("EXEC dbo.UpdateTmpInvoice @CheckNo"));
    }
}
