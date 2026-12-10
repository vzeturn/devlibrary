//! `fo.guest_picture` wire contract (RT-1558 S032, ADR 0207): the snake_case shape of the
//! cloud's `FoGuestPicture*` records, the `Problem` messages (same text), the reasons and the
//! delivery rule.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_uuid::Uuid;

const PAYLOAD: &str = r#"{"rvc":4,"room_no":" 101 ","folio_num":50012}"#;
const FOUND: &str =
    r#"{"rvc":4,"folio_num":50012,"content_type":"image/png","base64":"iVBORw0KGgo="}"#;
const NONE: &str = r#"{"rvc":4,"folio_num":50012,"reason":"picture_none"}"#;

fn payload(rvc: i32, room: &str, folio: i64) -> FoGuestPicturePayload {
    FoGuestPicturePayload {
        rvc,
        room_no: room.to_owned(),
        folio_num: folio,
    }
}

#[test]
fn the_picture_read_is_interactive_tried_once_with_the_dotnet_names() {
    assert_eq!(site_command_types::FO_GUEST_PICTURE, "fo.guest_picture");
    let spec = site_command_contract::find(Some(site_command_types::FO_GUEST_PICTURE)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(spec.max_attempts, 1);
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        FoGuestPicturePayload::aggregate_key(4, id),
        "fo-picture:4:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
    assert_eq!(FoGuestPicturePayload::MAX_BYTES, 524_288);
}

#[test]
fn payload_and_results_round_trip_and_absent_members_are_omitted() {
    let p = FoGuestPicturePayload::from_json(PAYLOAD).unwrap();
    assert_eq!(p, payload(4, " 101 ", 50012));
    assert_eq!(p.to_json(), PAYLOAD);

    let found = FoGuestPictureResult::from_json(FOUND).unwrap();
    assert_eq!(found.content_type.as_deref(), Some("image/png"));
    assert_eq!(found.reason, None);
    assert_eq!(found.to_json(), FOUND);
    let none = FoGuestPictureResult::from_json(NONE).unwrap();
    assert_eq!(none.base64, None);
    assert_eq!(none.content_type, None);
    assert_eq!(none.to_json(), NONE);
}

#[test]
fn the_reasons_keep_their_wire_values() {
    use fo_guest_picture_reasons as why;
    assert_eq!(why::FOLIO_NOT_IN_HOUSE, "folio_not_in_house");
    assert_eq!(why::NONE, "picture_none");
    assert_eq!(why::TOO_LARGE, "picture_too_large");
    assert_eq!(why::UNAVAILABLE, "picture_unavailable");
    assert_eq!(why::FORMAT_UNKNOWN, "picture_format_unknown");
}

#[test]
fn problems_use_the_dotnet_messages() {
    assert_eq!(payload(4, " 101 ", 50012).problem(), None);
    assert_eq!(payload(4, &"1".repeat(20), 1).problem(), None);
    let cases: [(FoGuestPicturePayload, &str); 5] = [
        (payload(0, "101", 1), "rvc must be positive"),
        (payload(4, " ", 1), "room must be 1..20 characters"),
        (
            payload(4, &"1".repeat(21), 1),
            "room must be 1..20 characters",
        ),
        (payload(4, "101", 0), "folio must be positive"),
        (payload(4, "101", -5), "folio must be positive"),
    ];
    for (p, why) in cases {
        assert_eq!(p.problem(), Some(why), "{p:?}");
    }
}
