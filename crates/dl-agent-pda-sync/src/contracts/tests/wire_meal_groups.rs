//! `fo.meal_groups` wire contract (RT-1738 S121): the snake_case shape of the cloud's
//! `MealCheckGroups` records (absent members omitted), the `Problem` messages and the delivery
//! rule. The same JSON is pinned by `MealCheckGroupsPayloadTests.cs`.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_uuid::Uuid;

const SEARCH: &str = r#"{"rvc":4,"meal_date":"2026-12-01","query":"han"}"#;
const GROUP: &str = r#"{"rvc":4,"meal_date":"2026-12-01","query":"","group_code":"ABC"}"#;
const RESULT: &str = r#"{"rvc":4,"groups":[{"group_code":"ABC","group_name":"Korea Tour","folios":2,"entitled":4}],"packages":[{"folio_num":9001,"room_no":"101","package_code":"BF","package_name":"Breakfast","entitled":2}]}"#;
const OFF: &str = r#"{"rvc":4,"groups":[],"packages":[],"reason":"fo_database_invalid"}"#;

fn payload(query: &str, group_code: Option<&str>) -> FoMealGroupsPayload {
    FoMealGroupsPayload {
        rvc: 4,
        meal_date: "2026-12-01".into(),
        query: query.into(),
        group_code: group_code.map(str::to_owned),
    }
}

#[test]
fn the_group_read_is_interactive_once() {
    assert_eq!(site_command_types::FO_MEAL_GROUPS, "fo.meal_groups");
    let read = site_command_contract::find(Some(site_command_types::FO_MEAL_GROUPS)).unwrap();
    assert_eq!(
        (read.delivery, read.max_attempts),
        (SiteCommandDelivery::Interactive, 1)
    );
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        FoMealGroupsPayload::aggregate_key(4, id),
        "fo-meal-group:4:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
    assert_eq!(FoMealGroupsPayload::MAX_GROUPS, 50);
}

#[test]
fn payloads_and_results_round_trip_with_absent_members_omitted() {
    let search = FoMealGroupsPayload::from_json(SEARCH).unwrap();
    assert_eq!(search, payload("han", None));
    assert_eq!(search.to_json(), SEARCH);
    let group = FoMealGroupsPayload::from_json(GROUP).unwrap();
    assert_eq!(group.group_code.as_deref(), Some("ABC"));
    assert_eq!(group.to_json(), GROUP);

    let r = FoMealGroupsResult::from_json(RESULT).unwrap();
    assert_eq!(r.groups[0].entitled, 4);
    assert_eq!(r.packages[0].folio_num, 9001);
    assert_eq!(r.to_json(), RESULT);
    let off = FoMealGroupsResult::from_json(OFF).unwrap();
    assert_eq!(off.reason.as_deref(), Some("fo_database_invalid"));
    assert_eq!(off.to_json(), OFF);
}

#[test]
fn problems_use_the_dotnet_messages() {
    assert_eq!(payload("", None).problem(), None);
    assert_eq!(payload("", Some("ABC")).problem(), None);
    let mut p = payload("", None);
    p.rvc = 0;
    assert_eq!(p.problem(), Some("rvc must be positive"));
    let mut p = payload("", None);
    p.meal_date = "01/12/2026".into();
    assert_eq!(p.problem(), Some("meal_date must be yyyy-MM-dd"));
    assert_eq!(
        payload(&"x".repeat(41), None).problem(),
        Some("query must be at most 40 characters")
    );
    assert_eq!(
        payload("", Some(" ")).problem(),
        Some("group_code must be 1..20 characters")
    );
    assert_eq!(
        payload("", Some("123456789012345678901")).problem(),
        Some("group_code must be 1..20 characters")
    );
}
