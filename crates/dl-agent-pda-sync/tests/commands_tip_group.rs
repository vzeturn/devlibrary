//! `pos.tip_group_sync` (RT-1776 S097) on hand-written fakes: the snapshot replaces the table, a
//! replay writes nothing twice, an empty snapshot clears it, a store without the table refuses
//! with nothing written, and the verb is advertised.

mod commands_support;

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{SiteCommandExecutor, runnable_order_types};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, PosTipGroupSyncPayload, PosTipGroupSyncResult, SyncCommand, SyncCommandResult,
    TipGroupRow, site_command_types, tip_group_reasons,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

fn row(c: i32, n: &str) -> TipGroupRow {
    TipGroupRow {
        item_class: c,
        tip_class: n.into(),
    }
}

fn sync(rows: Vec<TipGroupRow>) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: site_command_types::POS_TIP_GROUP_SYNC.into(),
        aggregate_key: PosTipGroupSyncPayload::AGGREGATE_KEY.into(),
        expected_hash: None,
        payload: stj::parse(&PosTipGroupSyncPayload { rows }.to_json()).unwrap(),
        created_by: "tips".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn run(store: &std::sync::Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    let log = Logger::none();
    SiteCommandExecutor::new(store.clone(), clock(1_795_680_000), &log)
        .execute(c, &Ctx::background())
        .expect("the command runs")
}

#[test]
fn a_snapshot_replaces_the_table_and_a_replay_writes_nothing_twice() {
    let store = FakeStore::new();
    store.state().tip.rows = vec![row(9, "Old")];
    let c = sync(vec![row(3, "Bar"), row(4, "Bar"), row(5, "Kitchen")]);
    let r = run(&store, &c);
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let body = PosTipGroupSyncResult::from_value(r.result.as_ref().unwrap()).unwrap();
    assert_eq!((body.outcome.as_str(), body.written), ("synced", 3));
    assert_eq!(
        store.state().tip.rows,
        vec![row(3, "Bar"), row(4, "Bar"), row(5, "Kitchen")]
    );
    store.state().tip.rows.clear();
    let again = run(&store, &c);
    assert_eq!(again.status, CommandStatus::Applied);
    assert!(
        store.state().tip.rows.is_empty(),
        "the replay is answered from the log"
    );
}

#[test]
fn an_empty_snapshot_clears_the_table() {
    let store = FakeStore::new();
    store.state().tip.rows = vec![row(1, "Bar")];
    let r = run(&store, &sync(vec![]));
    assert_eq!(r.status, CommandStatus::Applied);
    assert!(store.state().tip.rows.is_empty());
}

#[test]
fn a_store_without_the_table_refuses_and_writes_nothing() {
    let store = FakeStore::new();
    store.state().tip.table_missing = true;
    store.state().tip.rows = vec![row(1, "Keep")];
    let r = run(&store, &sync(vec![row(2, "Bar")]));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(tip_group_reasons::TABLE_MISSING));
    assert_eq!(store.state().tip.rows, vec![row(1, "Keep")]);
}

#[test]
fn a_duplicate_class_is_an_invalid_payload_and_the_verb_is_advertised() {
    let store = FakeStore::new();
    let r = run(&store, &sync(vec![row(2, "A"), row(2, "B")]));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert!(store.state().tip.rows.is_empty());
    assert!(runnable_order_types().contains(&site_command_types::POS_TIP_GROUP_SYNC.to_owned()));
}
