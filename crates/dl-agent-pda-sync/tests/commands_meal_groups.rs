//! `fo.meal_groups` (RT-1738 S121) on a hand-written fake source: a search answers the matching
//! groups ranked by code then name with no folios, a group's read answers that group and its
//! entitled folios, both are Applied with no command-log row, an unreadable Front Office is a
//! reason, a bad payload reads nothing, and the verb is advertised. The SQL text is pinned in
//! the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{
    FoMealGroupsRead, FoMealRead, FoMealSource, SiteCommandExecutor, filter_groups, reasons,
    runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, FoMealGroup, FoMealGroupsPayload, FoMealGroupsResult, FoMealPackage,
    SyncCommand, meal_check_reasons, site_command_types,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

#[derive(Default)]
struct FakeSource {
    read: FoMealGroupsRead,
    calls: Mutex<Vec<(i32, String, Option<String>)>>,
}

impl FoMealSource for FakeSource {
    fn meal_packages(
        &self,
        _rvc: i32,
        _room: &str,
        _meal_date: &str,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoMealRead> {
        Ok(FoMealRead::default())
    }

    fn meal_groups(
        &self,
        rvc: i32,
        meal_date: &str,
        group_code: Option<&str>,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoMealGroupsRead> {
        self.calls
            .lock()
            .unwrap()
            .push((rvc, meal_date.to_owned(), group_code.map(str::to_owned)));
        Ok(self.read.clone())
    }
}

fn group(code: &str, name: &str, folios: i32, entitled: i32) -> FoMealGroup {
    FoMealGroup {
        group_code: code.into(),
        group_name: name.into(),
        folios,
        entitled,
    }
}

fn package(folio: i64, room: &str) -> FoMealPackage {
    FoMealPackage {
        folio_num: folio,
        room_no: room.into(),
        package_code: "BF".into(),
        package_name: "Breakfast".into(),
        entitled: 2,
    }
}

fn groups() -> Vec<FoMealGroup> {
    vec![
        group("ABC", "Đoàn Hàn Quốc", 10, 20),
        group("HQ01", "Korea Tour", 3, 6),
        group("TOUR9", "Hà Nội Travel", 2, 4),
    ]
}

fn read_command(query: &str, group_code: Option<&str>) -> SyncCommand {
    let p = FoMealGroupsPayload {
        rvc: 4,
        meal_date: "2026-12-01".into(),
        query: query.into(),
        group_code: group_code.map(str::to_owned),
    };
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: site_command_types::FO_MEAL_GROUPS.into(),
        aggregate_key: FoMealGroupsPayload::aggregate_key(4, Uuid::new_v4()),
        expected_hash: None,
        payload: stj::parse(&p.to_json()).unwrap(),
        created_by: "meal_check".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn executor(store: &Arc<FakeStore>, source: Option<Arc<FakeSource>>) -> SiteCommandExecutor {
    let log = Logger::none();
    let e = SiteCommandExecutor::new(store.clone(), clock(1_795_680_000), &log);
    match source {
        Some(s) => e.with_fo_meal(s),
        None => e,
    }
}

fn result(source: &Arc<FakeSource>, c: &SyncCommand) -> FoMealGroupsResult {
    let store = FakeStore::new();
    let r = executor(&store, Some(source.clone()))
        .execute(c, &Ctx::background())
        .unwrap();
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(store.runs(), 0);
    assert!(!store.logged(c.command_id));
    FoMealGroupsResult::from_value(r.result.as_ref().unwrap()).unwrap()
}

#[test]
fn a_search_answers_the_matching_groups_without_folios() {
    let source = Arc::new(FakeSource {
        read: FoMealGroupsRead {
            groups: groups(),
            packages: vec![package(9001, "101")],
            reason: None,
        },
        ..Default::default()
    });

    let all = result(&source, &read_command("", None));
    assert_eq!(all.groups, groups());
    assert!(all.packages.is_empty(), "a search lists no folios");

    let korea = result(&source, &read_command(" han quoc ", None));
    assert_eq!(korea.groups, [group("ABC", "Đoàn Hàn Quốc", 10, 20)]);

    assert_eq!(
        *source.calls.lock().unwrap(),
        [
            (4, "2026-12-01".to_owned(), None),
            (4, "2026-12-01".to_owned(), None)
        ]
    );
}

#[test]
fn the_search_ranks_the_code_before_the_name() {
    let g = groups();
    let codes = |q: &str| -> Vec<String> {
        filter_groups(&g, q, 50)
            .into_iter()
            .map(|g| g.group_code)
            .collect()
    };
    assert_eq!(codes("hq01"), ["HQ01"]);
    assert_eq!(codes("h"), ["HQ01", "ABC", "TOUR9"]);
    assert_eq!(codes("tour"), ["TOUR9", "HQ01"]);
    assert_eq!(codes("ha noi"), ["TOUR9"]);
    assert!(codes("zzz").is_empty());
    assert_eq!(filter_groups(&g, "", 2).len(), 2);
}

#[test]
fn a_group_read_answers_the_group_and_its_folios() {
    let source = Arc::new(FakeSource {
        read: FoMealGroupsRead {
            groups: vec![group("ABC", "Đoàn Hàn Quốc", 2, 4)],
            packages: vec![package(9001, "101"), package(9002, "102")],
            reason: None,
        },
        ..Default::default()
    });

    let r = result(&source, &read_command("", Some(" ABC ")));

    assert_eq!(r.groups.len(), 1);
    assert_eq!(r.packages, [package(9001, "101"), package(9002, "102")]);
    assert_eq!(
        *source.calls.lock().unwrap(),
        [(4, "2026-12-01".to_owned(), Some("ABC".to_owned()))]
    );
}

#[test]
fn an_unreadable_front_office_is_a_reason_and_a_bad_read_is_refused() {
    let source = Arc::new(FakeSource {
        read: FoMealGroupsRead {
            reason: Some(meal_check_reasons::DATABASE_INVALID.into()),
            ..Default::default()
        },
        ..Default::default()
    });
    let off = result(&source, &read_command("", None));
    assert!(off.groups.is_empty());
    assert_eq!(
        off.reason.as_deref(),
        Some(meal_check_reasons::DATABASE_INVALID)
    );

    let store = FakeStore::new();
    let bad = executor(&store, Some(source.clone()))
        .execute(
            &read_command("", Some("123456789012345678901")),
            &Ctx::background(),
        )
        .unwrap();
    assert!(
        bad.reason
            .as_deref()
            .unwrap()
            .starts_with(reasons::INVALID_PAYLOAD),
        "{:?}",
        bad.reason
    );
    assert_eq!(
        source.calls.lock().unwrap().len(),
        1,
        "a bad payload reads nothing"
    );

    let without = executor(&store, None)
        .execute(&read_command("", None), &Ctx::background())
        .unwrap();
    assert_eq!(without.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
}

#[test]
fn the_group_read_is_advertised() {
    assert!(
        runnable_order_types()
            .iter()
            .any(|v| v == site_command_types::FO_MEAL_GROUPS)
    );
}
