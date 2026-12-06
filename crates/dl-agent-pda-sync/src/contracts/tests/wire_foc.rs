//! `order.foc_settle` wire contract (RT-2107 slice 6): the snake_case golden JSON the .NET side mirrors, the round trip,
//! the problems and the delivery.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const FOC: &str = r#"{"rvc_no":4,"check_no":7001,"cashier":"clerk-7","trn_code":510,"trn_sub":1,"amount":120000.5,"label":"OFFICE CHECK","note":"GM"}"#;
const NO_NOTE: &str = r#"{"rvc_no":4,"check_no":7001,"cashier":"clerk-7","trn_code":510,"trn_sub":0,"amount":50000,"label":"Kh\u00E1ch quen"}"#;

fn foc() -> OrderFocSettlePayload {
    OrderFocSettlePayload {
        rvc_no: 4,
        check_no: 7001,
        cashier: "clerk-7".into(),
        trn_code: 510,
        trn_sub: 1,
        amount: "120000.5".parse().unwrap(),
        label: "OFFICE CHECK".into(),
        note: Some("GM".into()),
    }
}

#[test]
fn the_verb_is_an_interactive_money_verb() {
    assert_eq!(money_command_types::FOC_SETTLE, "order.foc_settle");
    assert!(money_command_types::ALL.contains(&money_command_types::FOC_SETTLE));
    let spec = site_command_contract::find(Some(money_command_types::FOC_SETTLE)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(spec.max_attempts, 3);
}

#[test]
fn the_reasons_are_the_snake_case_values() {
    assert_eq!(
        [
            foc_command_reasons::FOC_CODE_INVALID,
            foc_command_reasons::FOC_OVER_DUE
        ],
        ["foc_code_invalid", "foc_over_due"]
    );
}

#[test]
fn the_payload_writes_and_reads_the_golden_json() {
    assert_eq!(foc().to_json(), FOC);
    assert_eq!(OrderFocSettlePayload::from_json(FOC).unwrap(), foc());
    let no_note = OrderFocSettlePayload {
        trn_sub: 0,
        amount: Decimal::from(50_000),
        label: "Khách quen".into(),
        note: None,
        ..foc()
    };
    assert_eq!(no_note.to_json(), NO_NOTE);
    assert_eq!(OrderFocSettlePayload::from_json(NO_NOTE).unwrap(), no_note);
}

#[test]
fn a_valid_payload_has_no_problem_and_each_bound_is_checked() {
    assert_eq!(foc().problem(), None);
    let bad = |f: fn(&mut OrderFocSettlePayload)| {
        let mut p = foc();
        f(&mut p);
        p.problem()
    };
    assert!(bad(|p| p.rvc_no = 0).is_some());
    assert!(bad(|p| p.check_no = 0).is_some());
    assert!(bad(|p| p.cashier = " ".into()).is_some());
    assert!(bad(|p| p.trn_code = 199).is_some());
    assert!(bad(|p| p.trn_sub = -1).is_some());
    assert!(bad(|p| p.amount = Decimal::ZERO).is_some());
    assert!(bad(|p| p.label = "  ".into()).is_some());
    assert!(bad(|p| p.label = "x".repeat(101)).is_some());
    assert!(bad(|p| p.note = Some("n".repeat(51))).is_some());
}
