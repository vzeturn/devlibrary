//! `order.tip_add` / `order.rounding_set` wire contract (RT-2107 S5): the snake_case golden JSON the .NET
//! `OtherPayCommandContractTests` pins byte for byte (nulls left out), the problems and the delivery.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const TIP: &str = r#"{"rvc_no":3,"check_no":7001,"cashier":"clerk-7","amount":50000}"#;
const TIP_FRACTION: &str = r#"{"rvc_no":3,"check_no":7001,"cashier":"clerk-7","amount":12.5}"#;
const ROUND: &str = r#"{"rvc_no":3,"check_no":7001,"cashier":"clerk-7","amount":-300}"#;
const CLEAR: &str = r#"{"rvc_no":3,"check_no":7001,"cashier":"clerk-7"}"#;

fn tip(amount: Decimal) -> OrderTipAddPayload {
    OrderTipAddPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        amount,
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

#[test]
fn both_verbs_are_interactive_money_verbs() {
    assert_eq!(money_command_types::TIP_ADD, "order.tip_add");
    assert_eq!(money_command_types::ROUNDING_SET, "order.rounding_set");
    for verb in [
        money_command_types::TIP_ADD,
        money_command_types::ROUNDING_SET,
    ] {
        assert!(money_command_types::ALL.contains(&verb), "{verb}");
        let spec = site_command_contract::find(Some(verb)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive, "{verb}");
        assert_eq!(spec.max_attempts, 3, "{verb}");
    }
    assert_eq!(money_command_reasons::INVALID_AMOUNT, "invalid_amount");
}

#[test]
fn the_payloads_write_and_read_the_golden_json() {
    assert_eq!(tip(Decimal::from(50_000)).to_json(), TIP);
    assert_eq!(
        OrderTipAddPayload::from_json(TIP).unwrap(),
        tip(Decimal::from(50_000))
    );
    let fraction: Decimal = "12.5".parse().unwrap();
    assert_eq!(tip(fraction).to_json(), TIP_FRACTION);
    assert_eq!(
        OrderTipAddPayload::from_json(TIP_FRACTION).unwrap(),
        tip(fraction)
    );
    assert_eq!(round(Some(Decimal::from(-300))).to_json(), ROUND);
    assert_eq!(
        OrderRoundingSetPayload::from_json(ROUND).unwrap(),
        round(Some(Decimal::from(-300)))
    );
    // A null amount (clear) is left out of the JSON and reads back as None, also when sent as an explicit null.
    assert_eq!(round(None).to_json(), CLEAR);
    assert_eq!(
        OrderRoundingSetPayload::from_json(CLEAR).unwrap(),
        round(None)
    );
    assert_eq!(
        OrderRoundingSetPayload::from_json(
            r#"{"rvc_no":3,"check_no":7001,"cashier":"clerk-7","amount":null}"#
        )
        .unwrap(),
        round(None)
    );
}

#[test]
fn the_problems_are_the_validation_messages() {
    assert_eq!(tip(Decimal::from(1)).problem(), None);
    assert_eq!(
        tip(Decimal::ZERO).problem(),
        Some("amount must be in (0, 9999999999]")
    );
    assert_eq!(
        tip(Decimal::from(10_000_000_000_i64)).problem(),
        Some("amount must be in (0, 9999999999]")
    );
    let mut p = tip(Decimal::from(1));
    p.rvc_no = 0;
    assert_eq!(p.problem(), Some("rvc_no must be positive"));
    p = tip(Decimal::from(1));
    p.check_no = 0;
    assert_eq!(p.problem(), Some("check_no must be positive"));
    p = tip(Decimal::from(1));
    p.cashier = " ".into();
    assert_eq!(p.problem(), Some("cashier must be 1..10 characters"));
    p.cashier = "x".repeat(11);
    assert_eq!(p.problem(), Some("cashier must be 1..10 characters"));

    assert_eq!(round(None).problem(), None);
    assert_eq!(round(Some(Decimal::ZERO)).problem(), None);
    assert_eq!(
        round(Some(Decimal::from(-9_999_999_999_i64))).problem(),
        None
    );
    assert_eq!(
        round(Some(Decimal::from(10_000_000_000_i64))).problem(),
        Some("amount must be within +-9999999999")
    );
    assert_eq!(
        round(Some(Decimal::from(-10_000_000_000_i64))).problem(),
        Some("amount must be within +-9999999999")
    );
}
