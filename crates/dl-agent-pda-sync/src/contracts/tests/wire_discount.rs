//! `order.discount_apply` / `order.discount_remove` wire contract (RT-2107 slice 1): the snake_case shape the .NET side
//! mirrors in a later slice (golden JSON), the round trip, the problems and the delivery.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const LINE: &str = r#"{"rvc_no":4,"check_no":7001,"target_trn_seq":400000012,"dsc_code":"D10","percent":10,"cashier":"clerk-7","workstation":"WS01","state_fingerprint":"cs1:0123456789abcdef0123456789abcdef"}"#;
const BILL: &str = r#"{"rvc_no":4,"check_no":7001,"dsc_code":"AMT","amount":25000.5,"reason":"Kh\u00E1ch quen","cashier":"clerk-7","state_fingerprint":"cs1:0123456789abcdef0123456789abcdef"}"#;
const APPLIED: &str = r#"{"trn_seq":400000013,"amount":-11550,"check_total":196350}"#;
const REMOVE: &str = r#"{"rvc_no":4,"check_no":7001,"trn_seq":400000013,"cashier":"clerk-7","state_fingerprint":"cs1:0123456789abcdef0123456789abcdef"}"#;
const REMOVED: &str = r#"{"check_total":207900}"#;
const FP: &str = "cs1:0123456789abcdef0123456789abcdef";

fn line() -> OrderDiscountApplyPayload {
    OrderDiscountApplyPayload {
        rvc_no: 4,
        check_no: 7001,
        target_trn_seq: Some(400_000_012),
        dsc_code: "D10".into(),
        percent: Some(Decimal::from(10)),
        amount: None,
        reason: None,
        cashier: "clerk-7".into(),
        workstation: Some("WS01".into()),
        state_fingerprint: FP.into(),
    }
}

fn bill() -> OrderDiscountApplyPayload {
    OrderDiscountApplyPayload {
        rvc_no: 4,
        check_no: 7001,
        target_trn_seq: None,
        dsc_code: "AMT".into(),
        percent: None,
        amount: Some("25000.5".parse().unwrap()),
        reason: Some("Khách quen".into()),
        cashier: "clerk-7".into(),
        workstation: None,
        state_fingerprint: FP.into(),
    }
}

fn remove() -> OrderDiscountRemovePayload {
    OrderDiscountRemovePayload {
        rvc_no: 4,
        check_no: 7001,
        trn_seq: 400_000_013,
        cashier: "clerk-7".into(),
        state_fingerprint: FP.into(),
    }
}

#[test]
fn both_verbs_are_interactive_money_verbs() {
    assert_eq!(money_command_types::DISCOUNT_APPLY, "order.discount_apply");
    assert_eq!(
        money_command_types::DISCOUNT_REMOVE,
        "order.discount_remove"
    );
    for verb in [
        money_command_types::DISCOUNT_APPLY,
        money_command_types::DISCOUNT_REMOVE,
    ] {
        assert!(money_command_types::ALL.contains(&verb), "{verb}");
        let spec = site_command_contract::find(Some(verb)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive, "{verb}");
        assert_eq!(spec.max_attempts, 3, "{verb}");
    }
}

#[test]
fn the_reasons_are_the_brief_snake_case_values() {
    use discount_command_reasons as r;
    assert_eq!(
        [
            r::CHECK_NOT_OPEN,
            r::LINE_NOT_FOUND,
            r::LINE_VOIDED,
            r::DISCOUNT_CODE_UNKNOWN,
            r::DISCOUNT_NOT_ALLOWED,
            r::STATE_CHANGED,
            r::BILL_HAS_PAYMENT,
            r::DISCOUNT_EXCEEDS_LINE,
        ],
        [
            "check_not_open",
            "line_not_found",
            "line_voided",
            "discount_code_unknown",
            "discount_not_allowed",
            "state_changed",
            "bill_has_payment",
            "discount_exceeds_line",
        ]
    );
}

#[test]
fn the_payloads_and_results_write_and_read_the_golden_json() {
    assert_eq!(line().to_json(), LINE);
    assert_eq!(OrderDiscountApplyPayload::from_json(LINE).unwrap(), line());
    assert_eq!(bill().to_json(), BILL);
    assert_eq!(OrderDiscountApplyPayload::from_json(BILL).unwrap(), bill());
    let applied = OrderDiscountApplyResult {
        trn_seq: 400_000_013,
        amount: Decimal::from(-11_550),
        check_total: Decimal::from(196_350),
    };
    assert_eq!(applied.to_json(), APPLIED);
    assert_eq!(
        OrderDiscountApplyResult::from_json(APPLIED).unwrap(),
        applied
    );
    assert_eq!(remove().to_json(), REMOVE);
    assert_eq!(
        OrderDiscountRemovePayload::from_json(REMOVE).unwrap(),
        remove()
    );
    let removed = OrderDiscountRemoveResult {
        check_total: Decimal::from(207_900),
    };
    assert_eq!(removed.to_json(), REMOVED);
    assert_eq!(
        OrderDiscountRemoveResult::from_json(REMOVED).unwrap(),
        removed
    );
}

#[test]
fn explicit_nulls_read_as_absent() {
    let json = r#"{"rvc_no":4,"check_no":7001,"target_trn_seq":null,"dsc_code":"D10","percent":null,"amount":null,"reason":null,"cashier":"clerk-7","workstation":null,"state_fingerprint":"cs1:0123456789abcdef0123456789abcdef"}"#;
    let p = OrderDiscountApplyPayload::from_json(json).unwrap();
    assert_eq!(p.target_trn_seq, None);
    assert_eq!(p.percent, None);
    assert_eq!(p.amount, None);
    assert_eq!(p.problem(), None, "the code's own rate");
}

#[test]
fn apply_problems_in_order() {
    let with = |f: fn(&mut OrderDiscountApplyPayload)| {
        let mut p = line();
        f(&mut p);
        p.problem()
    };
    assert_eq!(line().problem(), None);
    assert_eq!(bill().problem(), None);
    assert_eq!(with(|p| p.rvc_no = 0), Some("rvc_no must be positive"));
    assert_eq!(with(|p| p.check_no = 0), Some("check_no must be positive"));
    assert_eq!(
        with(|p| p.target_trn_seq = Some(0)),
        Some("target_trn_seq must be positive or null")
    );
    let code = Some("dsc_code must be 1..20 characters without surrounding spaces");
    assert_eq!(with(|p| p.dsc_code = String::new()), code);
    assert_eq!(with(|p| p.dsc_code = " D10".into()), code);
    assert_eq!(with(|p| p.dsc_code = "X".repeat(21)), code);
    assert_eq!(
        with(|p| p.amount = Some(Decimal::from(5))),
        Some("percent and amount are exclusive")
    );
    let pct = Some("percent must be in (0, 100]");
    assert_eq!(with(|p| p.percent = Some(Decimal::ZERO)), pct);
    assert_eq!(with(|p| p.percent = Some(Decimal::from(101))), pct);
    assert_eq!(with(|p| p.percent = Some(Decimal::from(100))), None);
    let amount = |a: &str| {
        let mut p = bill();
        p.amount = Some(a.parse().unwrap());
        p.problem()
    };
    assert_eq!(amount("0"), Some("amount must be in (0, 9999999999]"));
    assert_eq!(
        amount("10000000000"),
        Some("amount must be in (0, 9999999999]")
    );
    assert_eq!(amount("1.005"), Some("amount must have at most 2 decimals"));
    assert_eq!(
        with(|p| p.reason = Some("x".repeat(31))),
        Some("reason must be at most 30 characters")
    );
    assert_eq!(with(|p| p.reason = Some("ễ".repeat(30))), None);
    assert_eq!(
        with(|p| p.cashier = " ".into()),
        Some("cashier must be 1..10 characters")
    );
    assert_eq!(
        with(|p| p.workstation = Some("W".repeat(21))),
        Some("workstation must be at most 20 characters")
    );
    assert_eq!(
        with(|p| p.state_fingerprint = String::new()),
        Some("state_fingerprint is required")
    );
    assert_eq!(
        with(|p| p.state_fingerprint = "c".repeat(65)),
        Some("state_fingerprint must be at most 64 characters")
    );
}

#[test]
fn remove_problems_in_order() {
    let with = |f: fn(&mut OrderDiscountRemovePayload)| {
        let mut p = remove();
        f(&mut p);
        p.problem()
    };
    assert_eq!(remove().problem(), None);
    assert_eq!(with(|p| p.rvc_no = -1), Some("rvc_no must be positive"));
    assert_eq!(with(|p| p.check_no = 0), Some("check_no must be positive"));
    assert_eq!(with(|p| p.trn_seq = 0), Some("trn_seq must be positive"));
    assert_eq!(
        with(|p| p.cashier = "x".repeat(11)),
        Some("cashier must be 1..10 characters")
    );
    assert_eq!(
        with(|p| p.state_fingerprint = "  ".into()),
        Some("state_fingerprint is required")
    );
}
