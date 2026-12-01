//! `pos.po_number_read` wire contract (RT-1501): the snake_case shape of the cloud's
//! `PosPoNumberRead*` records (the same JSON `PosPoNumberReadPayloadTests` pins in C#), the
//! `Problem` messages (same text) and the delivery rule.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const PAYLOAD: &str = r#"{"check_no":400000101,"limit":5,"reason":"acceptance"}"#;
const RESULT: &str = concat!(
    r#"{"rows":[{"rvc_no":4,"check_no":400000101,"po_number_masked":"101-N*****","length":10,"empty":false}],"#,
    r#""truncated":true}"#
);

fn payload(check_no: Option<i64>, limit: i32, reason: Option<&str>) -> PosPoNumberReadPayload {
    PosPoNumberReadPayload {
        check_no,
        limit,
        reason: reason.map(str::to_owned),
    }
}

#[test]
fn wire_pos_po_number_read_is_durable_with_the_dotnet_names() {
    assert_eq!(site_command_types::POS_PO_NUMBER_READ, "pos.po_number_read");
    assert_eq!(PosPoNumberReadPayload::AGGREGATE, "pos-po-number");
    let spec = site_command_contract::find(Some(site_command_types::POS_PO_NUMBER_READ)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Durable);
    assert_eq!(spec.max_attempts, 3);
}

#[test]
fn wire_pos_po_number_read_round_trips_in_the_dotnet_shape() {
    let p = PosPoNumberReadPayload::from_json(PAYLOAD).unwrap();
    assert_eq!(p, payload(Some(400000101), 5, Some("acceptance")));
    assert_eq!(p.to_json(), PAYLOAD);
    let empty = PosPoNumberReadPayload::from_json("{}").unwrap();
    assert_eq!(empty, PosPoNumberReadPayload::default());
    assert_eq!(empty.limit, 20);
    assert_eq!(empty.to_json(), r#"{"limit":20}"#);

    let r = PosPoNumberReadResult::from_json(RESULT).unwrap();
    assert_eq!(r.rows[0].po_number_masked, "101-N*****");
    assert!(r.truncated);
    assert_eq!(r.to_json(), RESULT);
}

#[test]
fn wire_pos_po_number_read_problems_use_the_dotnet_messages() {
    assert_eq!(payload(None, 20, None).problem(), None);
    assert_eq!(payload(Some(1), 1, None).problem(), None);
    assert_eq!(payload(None, 50, Some(&"r".repeat(300))).problem(), None);
    assert_eq!(
        payload(Some(0), 20, None).problem(),
        Some("check_no must be positive")
    );
    assert_eq!(
        payload(None, 0, None).problem(),
        Some("limit must be 1..50")
    );
    assert_eq!(
        payload(None, 51, None).problem(),
        Some("limit must be 1..50")
    );
    assert_eq!(
        payload(None, 20, Some(&"r".repeat(301))).problem(),
        Some("reason must be at most 300 characters")
    );
}
