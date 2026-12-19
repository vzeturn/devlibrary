//! The RT-2107 POS verb wire contracts: the snake_case JSON the .NET side mirrors, the round trip, the problems and the
//! delivery.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

fn gift() -> OrderGiftcardTenderPayload {
    OrderGiftcardTenderPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        card_id: "GC0001".into(),
        amount: Decimal::from(50_000),
        note: Some("Voucher".into()),
    }
}

#[test]
fn a_tender_giftcard_payload_round_trips_and_maps_the_reference_to_the_giftcard_note() {
    let p = OrderTenderGiftcardPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        card_id: "GC0001".into(),
        amount: Decimal::from(50_000),
        reference: Some("GC-1".into()),
    };
    assert_eq!(p.problem(), None);
    let back = OrderTenderGiftcardPayload::from_json(&p.to_json()).unwrap();
    assert_eq!(back, p);
    let g = p.to_giftcard_tender();
    assert_eq!(
        (g.card_id.as_str(), g.note.as_deref()),
        ("GC0001", Some("GC-1"))
    );
    let blank = OrderTenderGiftcardPayload {
        card_id: " ".into(),
        ..p
    };
    assert!(blank.problem().is_some());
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
        cap_to_due: false,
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

#[test]
fn the_verbs_are_interactive_money_verbs() {
    for (name, verb) in [
        (
            "order.giftcard_tender",
            money_command_types::GIFTCARD_TENDER,
        ),
        (
            "order.tender_giftcard",
            money_command_types::TENDER_GIFTCARD,
        ),
        (
            "order.currency_tender",
            money_command_types::CURRENCY_TENDER,
        ),
        ("order.deposit_settle", money_command_types::DEPOSIT_SETTLE),
        ("member.points_balance", money_command_types::POINTS_BALANCE),
    ] {
        assert_eq!(verb, name);
        assert!(money_command_types::ALL.contains(&verb));
        let spec = site_command_contract::find(Some(verb)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
        assert_eq!(spec.max_attempts, 3);
    }
}

#[test]
fn the_reasons_are_the_snake_case_values() {
    assert_eq!(
        [
            pos_verb_reasons::GIFTCARD_NO_BALANCE,
            pos_verb_reasons::GIFTCARD_INSUFFICIENT,
            pos_verb_reasons::GIFTCARD_OVER_DUE,
            pos_verb_reasons::GIFTCARD_IS_ROOM,
            pos_verb_reasons::CURRENCY_UNKNOWN,
            pos_verb_reasons::TENDER_UNBALANCED,
            pos_verb_reasons::TENDER_OVER_DUE,
            pos_verb_reasons::CARD_UNDER_LIMIT,
        ],
        [
            "giftcard_no_balance",
            "giftcard_insufficient",
            "giftcard_over_due",
            "giftcard_is_room",
            "currency_unknown",
            "tender_unbalanced",
            "tender_over_due",
            "card_under_limit",
        ]
    );
}

#[test]
fn the_payloads_round_trip_with_snake_case_keys() {
    let g = gift();
    let json = g.to_json();
    for key in [
        "\"rvc_no\"",
        "\"check_no\"",
        "\"card_id\"",
        "\"amount\"",
        "\"note\"",
    ] {
        assert!(json.contains(key), "{key} in {json}");
    }
    assert_eq!(OrderGiftcardTenderPayload::from_json(&json).unwrap(), g);

    let c = currency();
    let json = c.to_json();
    for key in [
        "\"pay_base\"",
        "\"base_cash\"",
        "\"cr_code\"",
        "\"foreign_amount\"",
        "\"foreign_base\"",
        "\"change_base\"",
    ] {
        assert!(json.contains(key), "{key} in {json}");
    }
    assert_eq!(OrderCurrencyTenderPayload::from_json(&json).unwrap(), c);

    let d = deposit();
    assert_eq!(
        OrderDepositSettlePayload::from_json(&d.to_json()).unwrap(),
        d
    );
    let m = MemberPointsBalancePayload {
        member_id: "M1".into(),
    };
    assert!(m.to_json().contains("\"member_id\""));
    assert_eq!(
        MemberPointsBalancePayload::from_json(&m.to_json()).unwrap(),
        m
    );
}

#[test]
fn an_absent_gift_note_reads_as_none() {
    let mut g = gift();
    g.note = None;
    assert_eq!(
        OrderGiftcardTenderPayload::from_json(&g.to_json()).unwrap(),
        g
    );
}

#[test]
fn valid_payloads_have_no_problem_and_each_bound_is_checked() {
    assert_eq!(gift().problem(), None);
    assert_eq!(currency().problem(), None);
    assert_eq!(deposit().problem(), None);
    assert_eq!(
        MemberPointsBalancePayload {
            member_id: "M1".into()
        }
        .problem(),
        None
    );

    let g = |f: fn(&mut OrderGiftcardTenderPayload)| {
        let mut p = gift();
        f(&mut p);
        p.problem()
    };
    assert!(g(|p| p.rvc_no = 0).is_some());
    assert!(g(|p| p.check_no = 0).is_some());
    assert!(g(|p| p.cashier = " ".into()).is_some());
    assert!(g(|p| p.card_id = " ".into()).is_some());
    assert!(g(|p| p.amount = Decimal::ZERO).is_some());

    let c = |f: fn(&mut OrderCurrencyTenderPayload)| {
        let mut p = currency();
        f(&mut p);
        p.problem()
    };
    assert!(c(|p| p.cr_code = 1).is_some());
    assert!(c(|p| p.cr_code = 10_000).is_some());
    assert!(c(|p| p.foreign_amount = Decimal::ZERO).is_some());
    assert!(c(|p| p.pay_base = Decimal::from(-1)).is_some());

    let mut d = deposit();
    d.card_id = String::new();
    assert!(d.problem().is_some());
    assert!(
        MemberPointsBalancePayload {
            member_id: " ".into()
        }
        .problem()
        .is_some()
    );
}

const CLOUD_FX: &str = r#"{"rvc_no":4,"check_no":7001,"cashier":"clerk-7","cr_code":2,"pay_base":1000000,"foreign_amount":50.5,"change_base":0,"ex_rate":25000,"reference":"USD"}"#;
const CLOUD_FX_NO_REF: &str = r#"{"rvc_no":4,"check_no":7001,"cashier":"clerk-7","cr_code":3,"pay_base":250000,"foreign_amount":12,"change_base":5000,"ex_rate":0.0425}"#;

#[test]
fn the_cloud_tender_foreign_payload_decodes_and_maps_to_a_currency_tender() {
    // Samples from azolo-pda-order 1857fc0a (apps/sql-sync-agent/rust/src/contracts/tests/wire_fx.rs), RT-2973.
    assert_eq!(money_command_types::TENDER_FOREIGN, "order.tender_foreign");
    assert!(money_command_types::ALL.contains(&money_command_types::TENDER_FOREIGN));
    assert!(money_command_types::ALL.contains(&money_command_types::CURRENCY_TENDER));
    let p = OrderTenderForeignPayload::from_json(CLOUD_FX).unwrap();
    assert_eq!(p.reference.as_deref(), Some("USD"));
    assert_eq!(p.problem(), None);
    let c = p.to_currency_tender();
    assert_eq!(c.base_cash, Decimal::ZERO);
    assert_eq!(c.foreign_base, Decimal::from(1_000_000));
    assert_eq!(c.foreign_amount, "50.5".parse().unwrap());
    let q = OrderTenderForeignPayload::from_json(CLOUD_FX_NO_REF).unwrap();
    assert_eq!(q.reference, None);
    assert_eq!(q.to_currency_tender().foreign_base, Decimal::from(255_000));
    assert_eq!(q.to_currency_tender().problem(), None);
    // RT-3820: only the tender_foreign mapping caps to the due; the currency_tender wire never carries the flag.
    assert!(c.cap_to_due && q.to_currency_tender().cap_to_due);
    let wire = OrderCurrencyTenderPayload::from_json(&c.to_json()).unwrap();
    assert!(!wire.cap_to_due);
    assert_eq!(
        OrderTenderForeignPayload::from_json(&p.to_json()).unwrap(),
        p
    );
}
