//! `txn.fo_post_batch` wire contract (RT-1558 S027, ADR 0217): name and keys, the snake_case
//! shape (`Wire/TxnFoPost.cs` holds the same JSON), the `Problem` messages in the .NET order and
//! the reversal negation.

use dl_decimal::Decimal;

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const LINE: &str = r#"{"trn_code":12,"trn_sub_code":3,"ref_number":"880001","amount":-100000,"sub_amount":-100000,"tax_amount":0,"tax_code":"","service_amount":0,"service_code":"","count":-1,"meal_period":1,"comment":"POS 3","origin_amount":-100000,"origin_currency":"VND","ex_rate":1,"sts_codes":["","","","","","","","3"],"stax_amount":-500,"stax_code":"VAT"}"#;
const RESULT: &str = r#"{"post_key":"fo:3:880001:2","outcome":"posted","replayed":false,"folio_num":5001,"balance_code":"A","lines":1,"total":-100000}"#;

fn payload_json() -> String {
    format!(
        r#"{{"rvc":3,"check_no":880001,"batch_no":2,"post_key":"fo:3:880001:2","reverses":"fo:3:880001:1","folio_num":5001,"balance_code":"A","offset":100000,"lines":[{LINE}],"actor":"cloud"}}"#
    )
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn payload() -> TxnFoPostBatchPayload {
    TxnFoPostBatchPayload::from_json(&payload_json()).unwrap()
}

#[test]
fn names_and_keys_match_the_dotnet_constants() {
    assert_eq!(txn_fo_post_types::FO_POST_BATCH, "txn.fo_post_batch");
    assert!(txn_command_types::is_txn(Some(
        txn_fo_post_types::FO_POST_BATCH
    )));
    assert_eq!(
        site_command_contract::find(Some(txn_fo_post_types::FO_POST_BATCH)).map(|s| s.delivery),
        Some(SiteCommandDelivery::Durable)
    );
    assert_eq!(txn_fo_post_scope::post_key(3, 880_001, 2), "fo:3:880001:2");
    assert_eq!(
        txn_fo_post_scope::aggregate_key(3, 880_001, 2),
        "txn:fo:3:880001:2"
    );
    assert!(txn_fo_post_reasons::is_held(
        txn_fo_post_reasons::HELD_CREDIT_LIMIT
    ));
    assert!(txn_fo_post_reasons::is_held(
        txn_fo_post_reasons::HELD_NO_POST
    ));
    assert!(!txn_fo_post_reasons::is_held(
        txn_fo_post_reasons::POST_FAILED
    ));
    assert_eq!((FO_POST_STS_CODES, FO_POST_MAX_LINES), (8, 200));
    assert_eq!(FO_POST_MAX_FOLIO, 9_999_999_999);
}

#[test]
fn payload_and_result_round_trip_in_the_dotnet_shape() {
    let p = payload();
    assert_eq!(p.problem(), None);
    assert_eq!(p.reverses.as_deref(), Some("fo:3:880001:1"));
    assert_eq!(p.lines[0].stax_amount, Some(dec("-500")));
    assert_eq!(p.total(), dec("-100000"));
    assert_eq!(p.to_json(), payload_json());

    let plain = TxnFoPostBatchPayload {
        reverses: None,
        lines: vec![TxnFoPostLine {
            stax_amount: None,
            ..p.lines[0].clone()
        }],
        ..p.clone()
    };
    let json = plain.to_json();
    assert!(
        !json.contains("reverses") && !json.contains("stax_amount"),
        "{json}"
    );
    assert_eq!(TxnFoPostBatchPayload::from_json(&json).unwrap(), plain);

    let r = TxnFoPostBatchResult::from_json(RESULT).unwrap();
    assert_eq!((r.lines, r.total), (1, dec("-100000")));
    assert_eq!(r.to_json(), RESULT);
}

#[test]
fn a_negated_line_flips_money_and_count_and_keeps_the_codes() {
    let l = payload().lines[0].clone();
    let n = l.negated();
    assert_eq!(
        (
            n.amount,
            n.sub_amount,
            n.origin_amount,
            n.count,
            n.stax_amount
        ),
        (
            dec("100000"),
            dec("100000"),
            dec("100000"),
            1,
            Some(dec("500"))
        )
    );
    assert_eq!(
        (n.trn_code, n.trn_sub_code, n.ref_number.as_str()),
        (12, 3, "880001")
    );
    assert_eq!(n.sts_codes, l.sts_codes);
    assert_eq!(n.negated(), l);
}

#[test]
fn problems_follow_the_dotnet_order() {
    let base = payload;
    let cases: Vec<(TxnFoPostBatchPayload, &str)> = vec![
        (
            TxnFoPostBatchPayload { rvc: 0, ..base() },
            "Rvc must be 1..255.",
        ),
        (
            TxnFoPostBatchPayload {
                check_no: 0,
                ..base()
            },
            "CheckNo must be positive.",
        ),
        (
            TxnFoPostBatchPayload {
                batch_no: 0,
                ..base()
            },
            "BatchNo must be positive.",
        ),
        (
            TxnFoPostBatchPayload {
                post_key: "fo:3:880001:9".into(),
                ..base()
            },
            "PostKey must be fo:{Rvc}:{CheckNo}:{BatchNo}.",
        ),
        (
            TxnFoPostBatchPayload {
                reverses: Some("fo:3:880001:2".into()),
                ..base()
            },
            "Reverses must name an earlier batch of the same check.",
        ),
        (
            TxnFoPostBatchPayload {
                reverses: Some("fo:3:770001:1".into()),
                ..base()
            },
            "Reverses must name an earlier batch of the same check.",
        ),
        (
            TxnFoPostBatchPayload {
                reverses: Some("fo:3:880001:01".into()),
                ..base()
            },
            "Reverses must name an earlier batch of the same check.",
        ),
        (
            TxnFoPostBatchPayload {
                folio_num: 0,
                ..base()
            },
            "FolioNum must be 1..9999999999.",
        ),
        (
            TxnFoPostBatchPayload {
                balance_code: "ABCDEFGHIJK".into(),
                ..base()
            },
            "BalanceCode must be at most 10 characters.",
        ),
        (
            TxnFoPostBatchPayload {
                lines: vec![],
                ..base()
            },
            "Lines must hold 1..200 postings.",
        ),
        (
            TxnFoPostBatchPayload {
                offset: dec("0.001"),
                ..base()
            },
            "Offset is out of range.",
        ),
        (
            TxnFoPostBatchPayload {
                actor: " ".into(),
                ..base()
            },
            "Actor is required.",
        ),
    ];
    for (p, message) in cases {
        assert_eq!(p.problem().as_deref(), Some(message));
    }

    let line = |f: &dyn Fn(&mut TxnFoPostLine)| {
        let mut p = base();
        f(&mut p.lines[0]);
        p.problem()
    };
    assert_eq!(
        line(&|l| l.trn_code = 0).as_deref(),
        Some("Line 1: TrnCode must be positive.")
    );
    assert_eq!(
        line(&|l| l.trn_sub_code = 100).as_deref(),
        Some("Line 1: TrnSubCode must be 0..99.")
    );
    assert_eq!(
        line(&|l| l.amount = dec("1.005")).as_deref(),
        Some("Line 1: Amounts must have at most 2 decimals and stay below 10^16.")
    );
    assert_eq!(
        line(&|l| l.sts_codes.pop().map(drop).unwrap_or_default()).as_deref(),
        Some("Line 1: StsCodes must hold 8 codes of at most 20 characters.")
    );
    assert_eq!(
        line(&|l| l.comment = "x".repeat(201)).as_deref(),
        Some("Line 1: Comment must be at most 200 characters.")
    );
}
