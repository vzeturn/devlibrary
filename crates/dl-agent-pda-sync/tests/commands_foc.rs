//! `order.foc_settle` through the executor on the in-memory fake (RT-2107 S6): a FOC answers with the check and the
//! posted line, a replay answers from the log, a bad payload writes nothing.

mod commands_support;

use std::sync::Arc;

use dl_agent_pda_sync::commands::SiteCommandExecutor;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderFocSettlePayload,
    OrderItemPostPayload, SyncCommand, SyncCommandResult, money_command_types as m,
    order_aggregate, order_command_types as o,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_uuid::Uuid;

use commands_support::{FakeStore, clock};

const RVC: i32 = 3;

fn exec(store: &Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    SiteCommandExecutor::new(store.clone(), clock(1_794_729_600), &Logger::none())
        .execute(c, &Ctx::background())
        .expect("the command runs")
}

fn command(type_: &str, payload: Json, aggregate_key: String) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.to_owned(),
        aggregate_key,
        expected_hash: None,
        payload,
        created_by: "clerk-7".to_owned(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn dec(n: i64) -> Decimal {
    Decimal::from(n)
}

fn check_with_item(store: &Arc<FakeStore>, price: i64) -> i64 {
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "SPA1".into(),
        num_guest: 1,
        cashier: "clerk-7".into(),
    };
    let opened = exec(
        store,
        &command(
            o::CHECK_OPEN,
            open.to_element(),
            order_aggregate::open(RVC, Uuid::new_v4()),
        ),
    );
    assert_eq!(opened.status, CommandStatus::Applied, "{:?}", opened.reason);
    let check = OrderCheckResult::result_from(opened.result.as_ref())
        .expect("an order check result")
        .check_no;
    let post = OrderItemPostPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        item_code: "CF01".into(),
        qty: dec(1),
        seat_no: 0,
        price: dec(price),
        note: None,
        open_name: None,
        allow_zero_open_price: false,
    };
    let posted = exec(
        store,
        &command(
            o::ITEM_POST,
            post.to_element(),
            format!("check:{RVC}:{check}"),
        ),
    );
    assert_eq!(posted.status, CommandStatus::Applied);
    check
}

fn foc(check: i64, amount: i64, label: &str) -> SyncCommand {
    let p = OrderFocSettlePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        trn_code: 510,
        trn_sub: 1,
        amount: dec(amount),
        label: label.into(),
        note: Some("GM".into()),
    };
    command(
        m::FOC_SETTLE,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

fn calls(store: &FakeStore, prefix: &str) -> usize {
    store
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

#[test]
fn a_foc_answers_with_the_check_and_a_replay_answers_from_the_log() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let c = foc(check, 250_000, "OFFICE CHECK");

    let first = exec(&store, &c);
    let replay = exec(&store, &c);

    assert_eq!(first.status, CommandStatus::Applied, "{:?}", first.reason);
    let line = OrderCheckResult::result_from(first.result.as_ref()).and_then(|r| r.trn_seq);
    assert!(line.is_some_and(|s| s > 0), "the posted FOC line");
    assert_eq!(replay, first);
    assert_eq!(calls(&store, "foc"), 1, "the batch ran once");
}

#[test]
fn a_bad_payload_is_rejected_and_writes_nothing() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);

    let blank = exec(&store, &foc(check, 100_000, "  "));
    let zero = exec(&store, &foc(check, 0, "OFFICE CHECK"));

    assert_eq!(blank.status, CommandStatus::Rejected);
    assert_eq!(zero.status, CommandStatus::Rejected);
    assert_eq!(calls(&store, "foc"), 0);
}

#[test]
fn a_foc_on_an_unknown_check_is_refused() {
    let store = FakeStore::new();
    let result = exec(&store, &foc(999_999, 100, "OFFICE CHECK"));
    assert_eq!(result.status, CommandStatus::Rejected);
}
