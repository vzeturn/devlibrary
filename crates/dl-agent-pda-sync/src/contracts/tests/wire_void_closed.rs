//! `order.check_void_closed` wire contract (RT-2107): the snake_case golden JSON the .NET side mirrors
//! (azolo-pda-order `CheckVoidClosedCommandContractTests`), the round trip, the problems and the delivery.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const VOID: &str =
    r#"{"rvc_no":4,"check_no":7001,"cashier":"mgr-1","reason":"Kh\u00E1ch h\u1EE7y b\u00E0n"}"#;
const RESULT: &str = r#"{"rvc_no":4,"check_no":7001,"voided_lines":3,"voided_total":120000.5,"folio_reversed":true,"folio_num":50012,"reversed_lines":2,"reversed_amount":-120000.5}"#;

fn void() -> OrderCheckVoidClosedPayload {
    OrderCheckVoidClosedPayload {
        rvc_no: 4,
        check_no: 7001,
        cashier: "mgr-1".into(),
        reason: "Khách hủy bàn".into(),
    }
}

fn result() -> OrderCheckVoidClosedResult {
    OrderCheckVoidClosedResult {
        rvc_no: 4,
        check_no: 7001,
        voided_lines: 3,
        voided_total: "120000.5".parse().unwrap(),
        folio_reversed: true,
        folio_num: 50_012,
        reversed_lines: 2,
        reversed_amount: "-120000.5".parse().unwrap(),
    }
}

#[test]
fn the_verb_is_an_interactive_money_verb() {
    assert_eq!(
        money_command_types::CHECK_VOID_CLOSED,
        "order.check_void_closed"
    );
    assert!(money_command_types::ALL.contains(&money_command_types::CHECK_VOID_CLOSED));
    let spec = site_command_contract::find(Some(money_command_types::CHECK_VOID_CLOSED)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(spec.max_attempts, 3);
}

#[test]
fn the_reasons_are_the_snake_case_values() {
    use void_closed_command_reasons as r;
    assert_eq!(
        [
            r::REOPEN_NOT_ALLOWED,
            r::PERMISSION_DENIED,
            r::CHECK_NOT_CURRENT_DAY,
            r::SHIFT4_CARD_VOID,
            r::MONEY_CARD_REMOTE,
            r::FOOD_COURT_UNSUPPORTED,
            r::AR_DB_UNREACHABLE,
            r::MEMBER_DB_UNREACHABLE,
            r::SCHEMA_UNSUPPORTED,
            r::VOID_LINES_LEFT,
        ],
        [
            "reopen_not_allowed",
            "permission_denied",
            "check_not_current_day",
            "shift4_card_void",
            "money_card_remote",
            "food_court_unsupported",
            "ar_db_unreachable",
            "member_db_unreachable",
            "schema_unsupported",
            "void_lines_left",
        ]
    );
}

#[test]
fn the_payload_and_the_result_write_and_read_the_golden_json() {
    assert_eq!(void().to_json(), VOID);
    assert_eq!(
        OrderCheckVoidClosedPayload::from_json(VOID).unwrap(),
        void()
    );
    assert_eq!(result().to_json(), RESULT);
    assert_eq!(
        OrderCheckVoidClosedResult::from_json(RESULT).unwrap(),
        result()
    );
}

#[test]
fn a_valid_payload_has_no_problem_and_each_bound_is_checked() {
    assert_eq!(void().problem(), None);
    let bad = |f: fn(&mut OrderCheckVoidClosedPayload)| {
        let mut p = void();
        f(&mut p);
        p.problem()
    };
    assert!(bad(|p| p.rvc_no = 0).is_some());
    assert!(bad(|p| p.check_no = 0).is_some());
    assert!(bad(|p| p.cashier = " ".into()).is_some());
    assert!(bad(|p| p.cashier = "c".repeat(11)).is_some());
    assert!(bad(|p| p.reason = "  ab ".into()).is_some());
    assert!(bad(|p| p.reason = "r".repeat(201)).is_some());
    assert_eq!(bad(|p| p.reason = "abc".into()), None);
    assert_eq!(bad(|p| p.reason = "ư".repeat(200)), None);
}
