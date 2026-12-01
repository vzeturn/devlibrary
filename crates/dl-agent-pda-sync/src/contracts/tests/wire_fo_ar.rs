//! `fo.ar_search` wire contract (RT-1558 S030): the snake_case shape of the cloud's `FoAr*`
//! records, the `Problem` messages (same text) and the delivery rule.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const PAYLOAD: &str = r#"{"rvc":4,"query":" cong ty ","limit":10}"#;
const RESULT: &str = concat!(
    r#"{"rvc":4,"accounts":[{"account_no":70012,"name":"ACME Travel","invoice_name":"ACME Travel Co","#,
    r#""vat_code":"0101234567","is_company":true,"balance":1250000.5,"credit_limit":5000000,"#,
    r#""credit_hold":false},{"account_no":70013,"name":"Công ty An","invoice_name":"","#,
    r#""vat_code":"","is_company":false,"balance":0,"credit_limit":0,"credit_hold":true}]}"#
);

fn payload(rvc: i32, query: &str, limit: i32) -> FoArSearchPayload {
    FoArSearchPayload {
        rvc,
        query: query.to_owned(),
        limit,
    }
}

#[test]
fn the_search_is_interactive_tried_once_with_the_dotnet_names() {
    assert_eq!(site_command_types::FO_AR_SEARCH, "fo.ar_search");
    let spec = site_command_contract::find(Some(site_command_types::FO_AR_SEARCH)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(spec.max_attempts, 1);
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        FoArSearchPayload::aggregate_key(4, id),
        "fo-ar:4:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
}

#[test]
fn payload_and_result_round_trip_with_decimal_money() {
    let p = FoArSearchPayload::from_json(PAYLOAD).unwrap();
    assert_eq!(p, payload(4, " cong ty ", 10));
    assert_eq!(p.to_json(), PAYLOAD);

    let r = FoArSearchResult::from_json(RESULT).unwrap();
    assert_eq!(
        r.accounts[0].balance,
        "1250000.5".parse::<Decimal>().unwrap()
    );
    assert_eq!(r.accounts[0].credit_limit, Decimal::from(5_000_000i64));
    assert!(r.accounts[0].is_company && !r.accounts[0].credit_hold);
    assert!(r.accounts[1].credit_hold);
    // The writer escapes non-ASCII as System.Text.Json's default encoder does.
    assert_eq!(
        r.to_json(),
        RESULT.replace("Công ty An", r"C\u00F4ng ty An")
    );
}

#[test]
fn problems_use_the_dotnet_messages() {
    assert_eq!(payload(4, " acme ", 10).problem(), None);
    assert_eq!(payload(4, &"1".repeat(40), 20).problem(), None);
    let cases: [(FoArSearchPayload, &str); 5] = [
        (payload(0, "acme", 10), "rvc must be positive"),
        (payload(4, " ", 10), "query must be 1..40 characters"),
        (
            payload(4, &"1".repeat(41), 10),
            "query must be 1..40 characters",
        ),
        (payload(4, "acme", 0), "limit must be 1..20"),
        (payload(4, "acme", 21), "limit must be 1..20"),
    ];
    for (p, why) in cases {
        assert_eq!(p.problem(), Some(why), "{p:?}");
    }
}
