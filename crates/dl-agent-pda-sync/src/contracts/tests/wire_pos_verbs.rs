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

#[test]
fn the_verbs_are_interactive_money_verbs() {
    for (name, verb) in [
        (
            "order.giftcard_tender",
            money_command_types::GIFTCARD_TENDER,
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
