//! Money card wire contract (RT-1558 S033b, ADR 0208): the snake_case shape of the cloud's
//! `MoneyCard*` records, the `Problem` messages (same text), the aggregates and the delivery
//! rule. The verbs are not order verbs: they are not advertised in the heartbeat.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const ISSUE: &str = r#"{"card_no":"MC0001","holder_name":"Nguyễn An","clerk":"C07"}"#;
const TOPUP: &str = r#"{"rvc_no":3,"card_no":"MC0001","amount":500000.5,"clerk":"C07"}"#;
const BALANCE: &str = r#"{"card_no":"MC0001","limit":50,"before":12}"#;
const ACCOUNT: &str = concat!(
    r#"{"card_no":"MC0001","account_id":"GCARD0132678904567","status":0,"balance":0,"#,
    r#""created_at":"2026-11-29T09:00:00","created_by":"C07"}"#
);
const TOPUP_RESULT: &str = concat!(
    r#"{"rvc_no":3,"card_no":"MC0001","account_id":"GCARD0132678904567","trn_seq":41,"#,
    r#""trn_type":101,"amount":500000.5,"balance":500000.5,"trn_time":"2026-11-29T09:05:00"}"#
);
const BALANCE_RESULT: &str = concat!(
    r#"{"card_no":"MC0001","account_id":"GCARD0132678904567","status":0,"balance":350000,"#,
    r#""holder_name":"An","entries":[{"trn_seq":42,"trn_type":301,"amount":-150000,"#,
    r#""balance_after":350000,"trn_time":"2026-11-29T10:00:00","rvc":3,"check_no":1201,"#,
    r#""cashier":"C07"},{"trn_seq":41,"trn_type":101,"amount":500000,"balance_after":500000,"#,
    r#""trn_time":"2026-11-29T09:05:00"}]}"#
);

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn issue(card: &str, holder: Option<&str>, clerk: &str) -> MoneyCardIssuePayload {
    MoneyCardIssuePayload {
        card_no: card.to_owned(),
        holder_name: holder.map(str::to_owned),
        clerk: clerk.to_owned(),
    }
}

fn top_up(rvc: i32, card: &str, amount: &str, clerk: &str) -> MoneyCardTopUpPayload {
    MoneyCardTopUpPayload {
        rvc_no: rvc,
        card_no: card.to_owned(),
        amount: dec(amount),
        clerk: clerk.to_owned(),
        check_no: None,
    }
}

fn balance(card: &str, limit: i32, before: Option<i64>) -> MoneyCardBalancePayload {
    MoneyCardBalancePayload {
        card_no: card.to_owned(),
        limit,
        before,
    }
}

#[test]
fn the_types_are_interactive_and_the_writes_share_the_card_aggregate() {
    assert_eq!(money_card_types::ISSUE, "moneycard.issue");
    assert_eq!(money_card_types::TOPUP, "moneycard.topup");
    assert_eq!(money_card_types::PAY, "moneycard.pay");
    assert_eq!(money_card_types::PAYVOID, "moneycard.payvoid");
    assert_eq!(money_card_types::BALANCE, "moneycard.balance");
    for (t, attempts) in [
        (money_card_types::ISSUE, 3),
        (money_card_types::TOPUP, 3),
        (money_card_types::PAY, 3),
        (money_card_types::PAYVOID, 3),
        (money_card_types::BALANCE, 1),
    ] {
        let spec = site_command_contract::find(Some(t)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive, "{t}");
        assert_eq!(spec.max_attempts, attempts, "{t}");
    }
    assert_eq!(
        MoneyCardIssuePayload::aggregate_key(" MC0001 "),
        "moneycard:MC0001"
    );
    assert_eq!(
        MoneyCardTopUpPayload::aggregate_key("MC0001"),
        "moneycard:MC0001"
    );
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        MoneyCardBalancePayload::aggregate_key(id),
        "moneycard-read:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
    assert_eq!(
        money_card_types::WRITES,
        &[
            money_card_types::ISSUE,
            money_card_types::TOPUP,
            money_card_types::PAY,
            money_card_types::PAYVOID
        ]
    );
}

#[test]
fn payloads_round_trip_and_omit_absent_options() {
    let p = MoneyCardIssuePayload::from_json(ISSUE).unwrap();
    assert_eq!(p, issue("MC0001", Some("Nguyễn An"), "C07"));
    assert_eq!(p.to_json(), ISSUE.replace("Nguyễn", r"Nguy\u1EC5n"));
    assert_eq!(
        issue("MC0001", None, "C07").to_json(),
        r#"{"card_no":"MC0001","clerk":"C07"}"#
    );

    let t = MoneyCardTopUpPayload::from_json(TOPUP).unwrap();
    assert_eq!(t, top_up(3, "MC0001", "500000.5", "C07"));
    assert_eq!(t.to_json(), TOPUP);

    let b = MoneyCardBalancePayload::from_json(BALANCE).unwrap();
    assert_eq!(b, balance("MC0001", 50, Some(12)));
    assert_eq!(b.to_json(), BALANCE);
    assert_eq!(
        balance("MC0001", 50, None).to_json(),
        r#"{"card_no":"MC0001","limit":50}"#
    );
}

#[test]
fn results_round_trip_with_decimal_money() {
    let a = MoneyCardStoreAccount::from_json(ACCOUNT).unwrap();
    assert_eq!(a.account_id, "GCARD0132678904567");
    assert_eq!(a.holder_name, None);
    assert_eq!(a.to_json(), ACCOUNT);

    let t = MoneyCardTopUpResult::from_json(TOPUP_RESULT).unwrap();
    assert_eq!((t.trn_seq, t.trn_type), (41, 101));
    assert_eq!(t.balance, dec("500000.5"));
    assert_eq!(t.to_json(), TOPUP_RESULT);

    let r = MoneyCardBalanceResult::from_json(BALANCE_RESULT).unwrap();
    assert_eq!(r.account.balance, Decimal::from(350_000i64));
    assert_eq!(r.account.holder_name.as_deref(), Some("An"));
    assert_eq!(r.entries.len(), 2);
    assert_eq!(r.entries[0].amount, Decimal::from(-150_000i64));
    assert_eq!(
        (r.entries[0].rvc, r.entries[0].check_no),
        (Some(3), Some(1201))
    );
    assert_eq!((r.entries[1].rvc, r.entries[1].check_no), (None, None));
    assert_eq!(r.to_json(), BALANCE_RESULT);
}

#[test]
fn problems_use_the_dotnet_messages() {
    let card_len = "card_no must be 1..30 characters";
    let card_text = "card_no must be printable ASCII without blanks";
    let clerk = "clerk must be 1..20 characters";
    assert_eq!(issue("MC0001", Some("An"), "C07").problem(), None);
    assert_eq!(issue("  ", None, "C07").problem(), Some(card_len));
    assert_eq!(
        issue(&"9".repeat(31), None, "C07").problem(),
        Some(card_len)
    );
    assert_eq!(issue("MC 01", None, "C07").problem(), Some(card_text));
    assert_eq!(issue("MCÁ1", None, "C07").problem(), Some(card_text));
    assert_eq!(
        issue("MC0001", Some(&"a".repeat(51)), "C07").problem(),
        Some("holder_name must be at most 50 characters")
    );
    assert_eq!(issue("MC0001", None, " ").problem(), Some(clerk));
    assert_eq!(
        issue("MC0001", None, &"c".repeat(21)).problem(),
        Some(clerk)
    );

    let amount = "amount must be above 0 and at most 1000000000000";
    assert_eq!(top_up(3, "MC0001", "1", "C07").problem(), None);
    assert_eq!(
        top_up(0, "MC0001", "1", "C07").problem(),
        Some("rvc_no must be positive")
    );
    assert_eq!(top_up(3, "", "1", "C07").problem(), Some(card_len));
    assert_eq!(top_up(3, "MC0001", "0", "C07").problem(), Some(amount));
    assert_eq!(top_up(3, "MC0001", "-5", "C07").problem(), Some(amount));
    let scale = "amount must have at most 4 decimal places";
    assert_eq!(top_up(3, "MC0001", "0.00001", "C07").problem(), Some(scale));
    assert_eq!(
        top_up(3, "MC0001", "10.12345", "C07").problem(),
        Some(scale)
    );
    assert_eq!(top_up(3, "MC0001", "10.1234", "C07").problem(), None);
    assert_eq!(
        top_up(3, "MC0001", "1000000000000.01", "C07").problem(),
        Some(amount)
    );
    assert_eq!(top_up(3, "MC0001", "1000000000000", "C07").problem(), None);
    assert_eq!(top_up(3, "MC0001", "1", "").problem(), Some(clerk));
    let mut on_check = top_up(3, "MC0001", "1", "C07");
    on_check.check_no = Some(0);
    assert_eq!(on_check.problem(), Some("check_no must be positive"));
    on_check.check_no = Some(9);
    assert_eq!(on_check.problem(), None);
    assert_eq!(
        on_check.to_json(),
        r#"{"rvc_no":3,"card_no":"MC0001","amount":1,"clerk":"C07","check_no":9}"#
    );

    assert_eq!(balance("MC0001", 1, None).problem(), None);
    assert_eq!(balance("MC0001", 200, Some(1)).problem(), None);
    assert_eq!(balance("", 10, None).problem(), Some(card_len));
    assert_eq!(
        balance("MC0001", 0, None).problem(),
        Some("limit must be 1..200")
    );
    assert_eq!(
        balance("MC0001", 201, None).problem(),
        Some("limit must be 1..200")
    );
    assert_eq!(
        balance("MC0001", 10, Some(0)).problem(),
        Some("before must be positive")
    );
}

#[test]
fn the_reasons_have_the_dotnet_text() {
    use money_card_reasons as r;
    assert_eq!(
        [
            r::TABLES_MISSING,
            r::MODE_OFF,
            r::REMOTE_MODE,
            r::CARD_FORMAT,
            r::EXISTS,
            r::NOT_FOUND,
            r::NOT_ACTIVE,
            r::TEXT_UNSUPPORTED,
        ],
        [
            "moneycard_tables_missing",
            "moneycard_mode_off",
            "moneycard_remote_mode",
            "moneycard_card_format",
            "moneycard_exists",
            "moneycard_not_found",
            "moneycard_not_active",
            "moneycard_text_unsupported",
        ]
    );
}
