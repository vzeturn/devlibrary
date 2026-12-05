//! `order.item_note` / `order.item_qty` wire contract (RT-2107 slice 2): the golden snake_case JSON the .NET side
//! mirrors, the round trip, the problems, the delivery and the advertised verbs.

use dl_decimal::Decimal;

use crate::commands::runnable_order_types;
use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const NOTE: &str = r#"{"rvc_no":4,"check_no":7001,"trn_seq":400000012,"note":"\u00CDt \u0111\u00E1","cashier":"clerk-7"}"#;
const CLEAR: &str = r#"{"rvc_no":4,"check_no":7001,"trn_seq":400000012,"cashier":"clerk-7"}"#;
const QTY: &str =
    r#"{"rvc_no":4,"check_no":7001,"trn_seq":400000012,"qty":2.5,"cashier":"clerk-7"}"#;

fn note() -> OrderItemNotePayload {
    OrderItemNotePayload {
        rvc_no: 4,
        check_no: 7001,
        trn_seq: 400_000_012,
        note: Some("Ít đá".into()),
        cashier: "clerk-7".into(),
    }
}

fn qty() -> OrderItemQtyPayload {
    OrderItemQtyPayload {
        rvc_no: 4,
        check_no: 7001,
        trn_seq: 400_000_012,
        qty: "2.5".parse().unwrap(),
        cashier: "clerk-7".into(),
    }
}

#[test]
fn both_verbs_are_interactive_advertised_order_verbs() {
    assert_eq!(order_command_types::ITEM_NOTE, "order.item_note");
    assert_eq!(order_command_types::ITEM_QTY, "order.item_qty");
    let advertised = runnable_order_types();
    for verb in [
        order_command_types::ITEM_NOTE,
        order_command_types::ITEM_QTY,
    ] {
        assert!(order_command_types::ALL.contains(&verb), "{verb}");
        assert!(
            advertised.iter().any(|t| t == verb),
            "{verb} in the heartbeat"
        );
        let spec = site_command_contract::find(Some(verb)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive, "{verb}");
        assert_eq!(spec.max_attempts, 3, "{verb}");
    }
}

#[test]
fn the_new_reasons_are_snake_case() {
    assert_eq!(
        order_command_reasons::SENT_QTY_DECREASE,
        "sent_qty_decrease"
    );
    assert_eq!(
        order_command_reasons::NOTES_UNSUPPORTED,
        "notes_unsupported"
    );
}

#[test]
fn the_payloads_write_and_read_the_golden_json() {
    assert_eq!(note().to_json(), NOTE);
    assert_eq!(OrderItemNotePayload::from_json(NOTE).unwrap(), note());
    let clear = OrderItemNotePayload {
        note: None,
        ..note()
    };
    assert_eq!(clear.to_json(), CLEAR);
    assert_eq!(OrderItemNotePayload::from_json(CLEAR).unwrap(), clear);
    assert_eq!(qty().to_json(), QTY);
    assert_eq!(OrderItemQtyPayload::from_json(QTY).unwrap(), qty());
    let null =
        r#"{"rvc_no":4,"check_no":7001,"trn_seq":400000012,"note":null,"cashier":"clerk-7"}"#;
    assert_eq!(OrderItemNotePayload::from_json(null).unwrap(), clear);
}

#[test]
fn a_blank_note_clears_and_a_note_is_trimmed() {
    assert_eq!(
        OrderItemNotePayload {
            note: None,
            ..note()
        }
        .text(),
        ""
    );
    assert_eq!(
        OrderItemNotePayload {
            note: Some("  ".into()),
            ..note()
        }
        .text(),
        ""
    );
    assert_eq!(
        OrderItemNotePayload {
            note: Some(" Ít đá ".into()),
            ..note()
        }
        .text(),
        "Ít đá"
    );
}

#[test]
fn note_problems_in_order() {
    let with = |f: fn(&mut OrderItemNotePayload)| {
        let mut p = note();
        f(&mut p);
        p.problem()
    };
    assert_eq!(note().problem(), None);
    assert_eq!(with(|p| p.rvc_no = 0), Some("rvc_no must be positive"));
    assert_eq!(with(|p| p.check_no = 0), Some("check_no must be positive"));
    assert_eq!(with(|p| p.trn_seq = 0), Some("trn_seq must be positive"));
    assert_eq!(
        with(|p| p.cashier = " ".into()),
        Some("cashier is required")
    );
    assert_eq!(with(|p| p.note = Some("ễ".repeat(250))), None);
    assert_eq!(
        with(|p| p.note = Some("x".repeat(251))),
        Some("note must be at most 250 characters")
    );
}

#[test]
fn qty_problems_in_order() {
    let with = |q: &str| {
        let mut p = qty();
        p.qty = q.parse().unwrap();
        p.problem()
    };
    assert_eq!(qty().problem(), None);
    let range = Some("qty must be in (0, 9999]");
    assert_eq!(with("0"), range);
    assert_eq!(with("-1"), range);
    assert_eq!(with("10000"), range);
    assert_eq!(with("9999"), None);
    let mut p = qty();
    p.trn_seq = -1;
    assert_eq!(p.problem(), Some("trn_seq must be positive"));
    let mut p = qty();
    p.qty = Decimal::from(3);
    p.cashier = String::new();
    assert_eq!(p.problem(), Some("cashier is required"));
}
