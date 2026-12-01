//! `fo.meal_package` / `pos.meal_check_post` wire contract (RT-1737 S117): the snake_case shape of
//! the cloud's `MealCheckStore` records (absent members omitted), the `Problem` messages and the
//! delivery rules. The same JSON is pinned by `MealCheckStorePayloadTests.cs`.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;
use dl_uuid::Uuid;

const READ: &str = r#"{"rvc":4,"room":"101","meal_date":"2026-12-01"}"#;
const PACKAGES: &str = r#"{"rvc":4,"packages":[{"folio_num":9001,"room_no":"101","package_code":"BF","package_name":"Breakfast","entitled":2}]}"#;
const OFF: &str = r#"{"rvc":4,"packages":[],"reason":"fo_database_invalid"}"#;
const POST: &str = r#"{"rvc":4,"usage_id":77,"meal_date":"2026-12-01","meal_period":1,"folio_num":9001,"package_code":"BF","qty":2,"trn_code":510,"trn_sub":0,"clerk":"cashier1"}"#;
const REVERSE: &str = r#"{"rvc":4,"usage_id":77,"meal_date":"2026-12-01","meal_period":1,"folio_num":9001,"package_code":"BF","qty":2,"trn_code":510,"trn_sub":0,"clerk":"cashier1","reverses":"6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a"}"#;

fn post() -> PosMealCheckPostPayload {
    PosMealCheckPostPayload::from_json(POST).unwrap()
}

#[test]
fn the_read_is_interactive_once_and_the_post_durable() {
    assert_eq!(site_command_types::FO_MEAL_PACKAGE, "fo.meal_package");
    assert_eq!(
        site_command_types::POS_MEAL_CHECK_POST,
        "pos.meal_check_post"
    );
    let read = site_command_contract::find(Some(site_command_types::FO_MEAL_PACKAGE)).unwrap();
    assert_eq!(
        (read.delivery, read.max_attempts),
        (SiteCommandDelivery::Interactive, 1)
    );
    let write = site_command_contract::find(Some(site_command_types::POS_MEAL_CHECK_POST)).unwrap();
    assert_eq!(
        (write.delivery, write.max_attempts),
        (SiteCommandDelivery::Durable, 8)
    );
    let id: Uuid = "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a".parse().unwrap();
    assert_eq!(
        FoMealPackagePayload::aggregate_key(4, id),
        "fo-meal:4:6f1f8a3e2c554c559a431f2e3d4c5b6a"
    );
    assert_eq!(
        PosMealCheckPostPayload::aggregate_key(4, 77),
        "meal-check:4:77"
    );
    assert_eq!(meal_check_reasons::DATABASE_INVALID, "fo_database_invalid");
    assert_eq!(
        meal_check_reasons::FOLIO_NOT_ENTITLED,
        "meal_folio_not_entitled"
    );
    assert_eq!(
        meal_check_reasons::TABLE_MISSING,
        "meal_check_table_missing"
    );
    assert_eq!(
        (
            meal_check_outcomes::POSTED,
            meal_check_outcomes::DELETED,
            meal_check_outcomes::NOTHING_POSTED
        ),
        ("posted", "deleted", "nothing_posted")
    );
}

#[test]
fn payloads_and_results_round_trip_with_absent_members_omitted() {
    let p = FoMealPackagePayload::from_json(READ).unwrap();
    assert_eq!(p.room, "101");
    assert_eq!(p.to_json(), READ);
    let r = FoMealPackageResult::from_json(PACKAGES).unwrap();
    assert_eq!(r.packages[0].entitled, 2);
    assert_eq!(r.to_json(), PACKAGES);
    let off = FoMealPackageResult::from_json(OFF).unwrap();
    assert_eq!(off.reason.as_deref(), Some("fo_database_invalid"));
    assert_eq!(off.to_json(), OFF);

    assert_eq!(post().to_json(), POST);
    let rev = PosMealCheckPostPayload::from_json(REVERSE).unwrap();
    assert_eq!(
        rev.reverses.unwrap().to_string(),
        "6f1f8a3e-2c55-4c55-9a43-1f2e3d4c5b6a"
    );
    assert_eq!(rev.to_json(), REVERSE);

    let done = PosMealCheckPostResult {
        outcome: "posted".into(),
        seq: Some(12),
    };
    assert_eq!(done.to_json(), r#"{"outcome":"posted","seq":12}"#);
    let none = PosMealCheckPostResult {
        outcome: "nothing_posted".into(),
        seq: None,
    };
    assert_eq!(none.to_json(), r#"{"outcome":"nothing_posted"}"#);
    assert_eq!(
        PosMealCheckPostResult::from_json(&none.to_json()).unwrap(),
        none
    );
}

#[test]
fn problems_use_the_dotnet_messages() {
    let read = |rvc: i32, room: &str, day: &str| FoMealPackagePayload {
        rvc,
        room: room.into(),
        meal_date: day.into(),
    };
    assert_eq!(read(4, "101", "2026-12-01").problem(), None);
    assert_eq!(
        read(0, "101", "2026-12-01").problem(),
        Some("rvc must be positive")
    );
    assert_eq!(
        read(4, " ", "2026-12-01").problem(),
        Some("room must be 1..10 characters")
    );
    assert_eq!(
        read(4, "12345678901", "2026-12-01").problem(),
        Some("room must be 1..10 characters")
    );
    assert_eq!(
        read(4, "101", "01/12/2026").problem(),
        Some("meal_date must be yyyy-MM-dd")
    );

    assert_eq!(post().problem(), None);
    let bad = |f: fn(&mut PosMealCheckPostPayload)| {
        let mut p = post();
        f(&mut p);
        p.problem()
    };
    assert_eq!(
        bad(|p| p.folio_num = 0),
        Some("rvc, usage_id and folio_num must be positive")
    );
    assert_eq!(
        bad(|p| p.meal_period = -1),
        Some("meal_date must be yyyy-MM-dd and meal_period not negative")
    );
    assert_eq!(
        bad(|p| p.package_code = String::new()),
        Some("package_code must be 1..30 characters")
    );
    assert_eq!(bad(|p| p.qty = 100), Some("qty must be 1..99"));
    assert_eq!(
        bad(|p| p.clerk = " ".into()),
        Some("clerk must be 1..30 characters")
    );
}
