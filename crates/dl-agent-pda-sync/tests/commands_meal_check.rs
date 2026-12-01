//! `fo.meal_package` / `pos.meal_check_post` (RT-1737 S117) on hand-written fakes: the read is
//! Applied with no command-log row, the post writes one `POSMealCheck` row once, a reversal deletes
//! exactly that row, a store that cannot take the write refuses with nothing written, and both
//! verbs are advertised. The SQL text is pinned in the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, Throw, clock};
use dl_agent_pda_sync::commands::{
    FoMealGroupsRead, FoMealRead, FoMealSource, SiteCommandExecutor, reasons, runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, FoMealPackage, FoMealPackagePayload, FoMealPackageResult,
    PosMealCheckPostPayload, PosMealCheckPostResult, SyncCommand, SyncCommandResult,
    meal_check_reasons, order_command_reasons, site_command_types,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

#[derive(Default)]
struct FakeSource {
    read: FoMealRead,
    calls: Mutex<Vec<(i32, String, String)>>,
}

impl FoMealSource for FakeSource {
    fn meal_packages(
        &self,
        rvc: i32,
        room: &str,
        meal_date: &str,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoMealRead> {
        self.calls
            .lock()
            .unwrap()
            .push((rvc, room.to_owned(), meal_date.to_owned()));
        Ok(self.read.clone())
    }

    /// The group read is pinned in `commands_meal_groups`.
    fn meal_groups(
        &self,
        _rvc: i32,
        _meal_date: &str,
        _group_code: Option<&str>,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoMealGroupsRead> {
        Ok(FoMealGroupsRead::default())
    }
}

fn command(type_: &str, key: String, payload: &str) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.into(),
        aggregate_key: key,
        expected_hash: None,
        payload: stj::parse(payload).unwrap(),
        created_by: "meal_check".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn read_command(room: &str) -> SyncCommand {
    let p = FoMealPackagePayload {
        rvc: 4,
        room: room.into(),
        meal_date: "2026-12-01".into(),
    };
    command(
        site_command_types::FO_MEAL_PACKAGE,
        FoMealPackagePayload::aggregate_key(4, Uuid::new_v4()),
        &p.to_json(),
    )
}

fn post(folio: i64, reverses: Option<Uuid>) -> SyncCommand {
    let p = PosMealCheckPostPayload {
        rvc: 4,
        usage_id: 77,
        meal_date: "2026-12-01".into(),
        meal_period: 1,
        folio_num: folio,
        package_code: "BF".into(),
        qty: 2,
        trn_code: 510,
        trn_sub: 0,
        clerk: "cashier1".into(),
        reverses,
    };
    command(
        site_command_types::POS_MEAL_CHECK_POST,
        PosMealCheckPostPayload::aggregate_key(4, 77),
        &p.to_json(),
    )
}

fn executor(store: &Arc<FakeStore>, source: Option<Arc<FakeSource>>) -> SiteCommandExecutor {
    let log = Logger::none();
    let e = SiteCommandExecutor::new(store.clone(), clock(1_795_680_000), &log);
    match source {
        Some(s) => e.with_fo_meal(s),
        None => e,
    }
}

fn run(store: &Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    executor(store, None)
        .execute(c, &Ctx::background())
        .expect("the command runs")
}

fn body(r: &SyncCommandResult) -> PosMealCheckPostResult {
    PosMealCheckPostResult::from_value(r.result.as_ref().unwrap()).unwrap()
}

#[test]
fn the_package_read_is_applied_with_no_command_log_row() {
    let store = FakeStore::new();
    let source = Arc::new(FakeSource {
        read: FoMealRead {
            packages: vec![FoMealPackage {
                folio_num: 9001,
                room_no: "101".into(),
                package_code: "BF".into(),
                package_name: "Breakfast".into(),
                entitled: 2,
            }],
            reason: None,
        },
        ..Default::default()
    });
    let c = read_command(" 101 ");

    let r = executor(&store, Some(source.clone()))
        .execute(&c, &Ctx::background())
        .unwrap();

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        r.result.as_ref().unwrap().to_string(),
        r#"{"rvc":4,"packages":[{"folio_num":9001,"room_no":"101","package_code":"BF","package_name":"Breakfast","entitled":2}]}"#
    );
    assert_eq!(
        *source.calls.lock().unwrap(),
        [(4, "101".to_owned(), "2026-12-01".to_owned())]
    );
    assert_eq!(store.runs(), 0);
    assert!(!store.logged(c.command_id));
}

#[test]
fn an_unreadable_front_office_is_a_reason_and_a_bad_read_is_refused() {
    let source = Arc::new(FakeSource {
        read: FoMealRead {
            packages: Vec::new(),
            reason: Some(meal_check_reasons::DATABASE_INVALID.into()),
        },
        ..Default::default()
    });
    let store = FakeStore::new();
    let r = executor(&store, Some(source.clone()))
        .execute(&read_command("101"), &Ctx::background())
        .unwrap();
    assert_eq!(r.status, CommandStatus::Applied);
    let read = FoMealPackageResult::from_value(r.result.as_ref().unwrap()).unwrap();
    assert!(read.packages.is_empty());
    assert_eq!(
        read.reason.as_deref(),
        Some(meal_check_reasons::DATABASE_INVALID)
    );

    let bad = executor(&store, Some(source.clone()))
        .execute(&read_command("12345678901"), &Ctx::background())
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

    let without = run(&store, &read_command("101"));
    assert_eq!(without.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
}

#[test]
fn a_post_writes_one_row_once() {
    let store = FakeStore::new();
    let c = post(9001, None);

    let r = run(&store, &c);
    let again = run(&store, &c);

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        body(&r),
        PosMealCheckPostResult {
            outcome: "posted".into(),
            seq: Some(12)
        }
    );
    assert_eq!(
        again.result, r.result,
        "a redelivery answers the logged outcome"
    );
    let rows = store.state().meal.rows.clone();
    assert_eq!(rows.len(), 1);
    let row = &rows[&12];
    assert_eq!(
        (row.database.as_str(), row.folio_num, row.qty),
        ("SMILE_FO", 9001, 2)
    );
    assert_eq!(
        (row.package_code.as_str(), row.clerk.as_str()),
        ("BF", "cashier1")
    );
    assert_eq!(store.work_runs(), 1);
}

#[test]
fn a_store_that_cannot_take_the_post_refuses_with_nothing_written() {
    let not_entitled = FakeStore::new();
    let r = run(&not_entitled, &post(9002, None));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(
        r.reason.as_deref(),
        Some(meal_check_reasons::FOLIO_NOT_ENTITLED)
    );

    let no_fo = FakeStore::new();
    no_fo.state().meal.database = None;
    let r = run(&no_fo, &post(9001, None));
    assert_eq!(
        r.reason.as_deref(),
        Some(meal_check_reasons::DATABASE_INVALID)
    );

    let no_table = FakeStore::new();
    no_table.state().meal.table_missing = true;
    let r = run(&no_table, &post(9001, None));
    assert_eq!(r.reason.as_deref(), Some(meal_check_reasons::TABLE_MISSING));

    for s in [&not_entitled, &no_fo, &no_table] {
        assert!(s.state().meal.rows.is_empty());
    }

    let mut wrong_key = post(9001, None);
    wrong_key.aggregate_key = "meal-check:4:78".into();
    let r = run(&FakeStore::new(), &wrong_key);
    assert_eq!(
        r.reason.as_deref(),
        Some("invalid_payload: AggregateKey does not match the usage")
    );
}

#[test]
fn an_unreachable_front_office_fails_the_post_for_a_retry_not_a_rejection() {
    let store = FakeStore::new();
    store.state().meal.unreachable = true;
    let c = post(9001, None);

    let err = executor(&store, None)
        .execute(&c, &Ctx::background())
        .expect_err("an unreachable Front Office is a retryable failure");
    assert!(err.to_string().contains("not reachable"), "{err}");
    assert!(store.state().meal.rows.is_empty());
    assert!(
        !store.logged(c.command_id),
        "nothing recorded, so a redelivery runs again"
    );

    store.state().meal.unreachable = false;
    let r = run(&store, &c);
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(body(&r).outcome, "posted");
    assert_eq!(store.state().meal.rows.len(), 1);
}

#[test]
fn a_late_post_after_checkout_still_writes_the_row() {
    let store = FakeStore::new();
    {
        let mut s = store.state();
        s.meal.entitled.clear();
        s.meal.checked_out.insert((9001, "BF".to_owned()));
    }
    let r = run(&store, &post(9001, None));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        body(&r),
        PosMealCheckPostResult {
            outcome: "posted".into(),
            seq: Some(12)
        }
    );
    assert_eq!(store.state().meal.rows[&12].folio_num, 9001);
}

#[test]
fn a_reversal_whose_row_is_already_gone_answers_nothing_posted() {
    let store = FakeStore::new();
    let first = post(9001, None);
    run(&store, &first);
    store.state().meal.rows.clear();

    let r = run(&store, &post(9001, Some(first.command_id)));

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        body(&r),
        PosMealCheckPostResult {
            outcome: "nothing_posted".into(),
            seq: Some(12)
        }
    );
}

#[test]
fn a_missing_grant_is_refused_as_sql_grants_missing() {
    let store = FakeStore::new();
    store.knobs().throw_in_work = Some(Throw::Sql(229, "permission denied".into()));
    let r = run(&store, &post(9001, None));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(
        r.reason.as_deref(),
        Some(order_command_reasons::SQL_GRANTS_MISSING)
    );
    assert!(store.state().meal.rows.is_empty());
}

#[test]
fn a_reversal_deletes_exactly_the_row_its_post_wrote() {
    let store = FakeStore::new();
    let first = post(9001, None);
    run(&store, &first);
    run(&store, &post(9001, None));
    assert_eq!(store.state().meal.rows.len(), 2);

    let r = run(&store, &post(9001, Some(first.command_id)));

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        body(&r),
        PosMealCheckPostResult {
            outcome: "deleted".into(),
            seq: Some(12)
        }
    );
    let left: Vec<i64> = store.state().meal.rows.keys().copied().collect();
    assert_eq!(left, [13]);
}

#[test]
fn a_reversal_of_a_post_that_wrote_nothing_deletes_nothing() {
    let store = FakeStore::new();
    let refused = post(9002, None);
    run(&store, &refused);
    run(&store, &post(9001, None));

    for reversed in [refused.command_id, Uuid::new_v4()] {
        let r = run(&store, &post(9001, Some(reversed)));
        assert_eq!(r.status, CommandStatus::Applied);
        assert_eq!(
            body(&r),
            PosMealCheckPostResult {
                outcome: "nothing_posted".into(),
                seq: None
            }
        );
    }
    assert_eq!(store.state().meal.rows.len(), 1);
}

#[test]
fn both_verbs_are_advertised() {
    let advertised = runnable_order_types();
    for verb in [
        site_command_types::FO_MEAL_PACKAGE,
        site_command_types::POS_MEAL_CHECK_POST,
    ] {
        assert!(advertised.iter().any(|v| v == verb), "{verb}");
    }
}
