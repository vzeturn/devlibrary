//! `fo.hotel_date` wire contract (RT-1610 S102): the snake_case shape of the cloud's
//! `FoHotelDate*` records (null members omitted), the `Problem` message and the delivery rule.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_uuid::Uuid;

const PAYLOAD: &str = r#"{"rvc":4}"#;
const ALIGNED: &str = r#"{"rvc":4,"pos_date":"2026-11-29","hotel_date":"2026-11-29"}"#;
const OFF: &str = r#"{"rvc":4,"pos_date":"2026-11-29","reason":"fo_interface_off"}"#;

#[test]
fn the_read_is_interactive_tried_once_with_the_dotnet_names() {
    assert_eq!(site_command_types::FO_HOTEL_DATE, "fo.hotel_date");
    let spec = site_command_contract::find(Some(site_command_types::FO_HOTEL_DATE)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(spec.max_attempts, 1);
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        FoHotelDatePayload::aggregate_key(4, id),
        "fo-date:4:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
    assert_eq!(fo_hotel_date_reasons::INTERFACE_OFF, "fo_interface_off");
    assert_eq!(
        fo_hotel_date_reasons::DATABASE_INVALID,
        "fo_database_invalid"
    );
    assert_eq!(
        fo_hotel_date_reasons::HOTEL_DATE_MISSING,
        "fo_hotel_date_missing"
    );
}

#[test]
fn payload_and_result_round_trip_with_absent_members_omitted() {
    let p = FoHotelDatePayload::from_json(PAYLOAD).unwrap();
    assert_eq!(p, FoHotelDatePayload { rvc: 4 });
    assert_eq!(p.to_json(), PAYLOAD);

    let aligned = FoHotelDateResult::from_json(ALIGNED).unwrap();
    assert_eq!(aligned.hotel_date.as_deref(), Some("2026-11-29"));
    assert_eq!(aligned.reason, None);
    assert_eq!(aligned.to_json(), ALIGNED);

    let off = FoHotelDateResult::from_json(OFF).unwrap();
    assert_eq!(off.hotel_date, None);
    assert_eq!(off.reason.as_deref(), Some("fo_interface_off"));
    assert_eq!(off.to_json(), OFF);

    let bare = FoHotelDateResult {
        rvc: 4,
        ..Default::default()
    };
    assert_eq!(bare.to_json(), r#"{"rvc":4}"#);
}

#[test]
fn problems_use_the_dotnet_message() {
    assert_eq!(FoHotelDatePayload { rvc: 4 }.problem(), None);
    assert_eq!(
        FoHotelDatePayload { rvc: 0 }.problem(),
        Some("rvc must be positive")
    );
}
