//! `order.check_reopen` through the executor on the in-memory fake (RT-1766 S085): the reopen
//! moves a closed bill back, reverses its folio post once, reports one site event, and refuses
//! an open, unknown or folio-guarded bill with nothing written.

mod commands_support;

use std::sync::{Arc, Mutex, PoisonError};

use dl_agent_pda_sync::commands::{SiteCommandExecutor, reasons};
use dl_agent_pda_sync::config::codes;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckClosePayload, OrderCheckOpenPayload, OrderCheckReopenPayload,
    OrderCheckReopenResult, OrderCheckResult, OrderItemPostPayload, OrderRoomChargePayload,
    OrderTenderAddPayload, SyncCommand, SyncCommandResult, money_command_reasons as money,
    money_command_types as m, order_aggregate, order_command_reasons, order_command_types as o,
    site_event_levels,
};
use dl_agent_pda_sync::reporting::{Logger, SiteEvents};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_uuid::Uuid;

use commands_support::{FAKE_FOLIO, FakeStore, clock};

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

fn on_check(type_: &str, payload: Json, check: i64) -> SyncCommand {
    command(type_, payload, format!("check:{RVC}:{check}"))
}

fn dec(n: i64) -> Decimal {
    Decimal::from(n)
}

fn tender(check: i64, amount: i64, payment_type: &str) -> SyncCommand {
    let p = OrderTenderAddPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        payment_type: payment_type.into(),
        amount: dec(amount),
        tendered: dec(amount),
        ..OrderTenderAddPayload::default()
    };
    on_check(m::TENDER_ADD, p.to_element(), check)
}

fn close(check: i64) -> SyncCommand {
    let p = OrderCheckClosePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
    };
    on_check(m::CHECK_CLOSE, p.to_element(), check)
}

fn applied(r: &SyncCommandResult) {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
}

/// An open check with one CF01 at `price`.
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
    applied(&opened);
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
    applied(&exec(
        store,
        &on_check(o::ITEM_POST, post.to_element(), check),
    ));
    check
}

fn count_calls(store: &FakeStore, prefix: &str) -> usize {
    store
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

// ---- order.check_reopen (RT-1766 S085)

#[derive(Default)]
struct RecordingEvents(Mutex<Vec<(String, String, dl_json::Map)>>);

impl SiteEvents for RecordingEvents {
    fn report(&self, level: &str, code: &str, _message: &str, detail: Option<dl_json::Map>) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push((
            level.to_owned(),
            code.to_owned(),
            detail.unwrap_or_default(),
        ));
    }
}

impl RecordingEvents {
    fn all(&self) -> Vec<(String, String, dl_json::Map)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn exec_with(
    store: &Arc<FakeStore>,
    events: &Arc<RecordingEvents>,
    c: &SyncCommand,
) -> SyncCommandResult {
    SiteCommandExecutor::new(store.clone(), clock(1_794_729_600), &Logger::none())
        .with_events(events.clone())
        .execute(c, &Ctx::background())
        .expect("the command runs")
}

fn reopen(check: i64) -> SyncCommand {
    let p = OrderCheckReopenPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "mgr-1".into(),
    };
    on_check(m::CHECK_REOPEN, p.to_element(), check)
}

fn room_charge(check: i64, amount: i64) -> SyncCommand {
    let p = OrderRoomChargePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        room_no: "0501".into(),
        folio_num: FAKE_FOLIO,
        amount: dec(amount),
        ..OrderRoomChargePayload::default()
    };
    on_check(m::ROOM_CHARGE, p.to_element(), check)
}

/// A closed bill of one CF01 at `amount`, settled by a room charge.
fn room_charged_closed_bill(store: &Arc<FakeStore>, amount: i64) -> i64 {
    let check = check_with_item(store, amount);
    applied(&exec(store, &room_charge(check, amount)));
    applied(&exec(store, &close(check)));
    check
}

fn folio_net(store: &FakeStore) -> Decimal {
    store
        .state()
        .orders
        .folio
        .iter()
        .fold(Decimal::ZERO, |a, x| a + *x)
}

#[test]
fn a_room_charged_reopen_reverses_the_folio_once_and_a_reclose_nets_to_one_close() {
    let store = FakeStore::new();
    let events = Arc::new(RecordingEvents::default());
    let check = room_charged_closed_bill(&store, 120_000);
    let single_close = folio_net(&store);

    let c = reopen(check);
    let first = exec_with(&store, &events, &c);
    let replay = exec_with(&store, &events, &c);

    applied(&first);
    assert_eq!(replay, first);
    assert_eq!(count_calls(&store, "reopen"), 1);
    let done = OrderCheckReopenResult::result_from(first.result.as_ref()).expect("a reopen result");
    assert_eq!(
        (
            done.folio_reversed,
            done.folio_num,
            done.reversed_lines,
            done.reversed_amount
        ),
        (true, FAKE_FOLIO, 1, Decimal::ZERO - dec(120_000))
    );
    assert_eq!(done.check.check_no, check);
    assert_eq!(store.state().orders.checks[&(RVC, check)].status, 1);
    assert_eq!(folio_net(&store), Decimal::ZERO);

    applied(&exec(&store, &close(check)));

    assert_eq!(single_close, dec(120_000));
    assert_eq!(folio_net(&store), single_close);
    assert_eq!(
        store.state().orders.folio,
        vec![dec(120_000), Decimal::ZERO - dec(120_000), dec(120_000)]
    );
}

#[test]
fn an_applied_reopen_reports_one_site_event_with_ids_and_counts_only() {
    let store = FakeStore::new();
    let events = Arc::new(RecordingEvents::default());
    let check = room_charged_closed_bill(&store, 90_000);
    let c = reopen(check);

    applied(&exec_with(&store, &events, &c));
    applied(&exec_with(&store, &events, &c));

    let all = events.all();
    assert_eq!(all.len(), 1, "a replay reports nothing");
    let (level, code, detail) = &all[0];
    assert_eq!(level, site_event_levels::INFO);
    assert_eq!(code, codes::CHECK_REOPEN_FO_REVERSE);
    let mut keys: Vec<&str> = detail.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "check_no",
            "command_id",
            "folio_reversed",
            "reversed_lines",
            "rvc_no"
        ]
    );
}

#[test]
fn a_cash_bill_reopens_without_a_folio_reversal() {
    let store = FakeStore::new();
    let events = Arc::new(RecordingEvents::default());
    let check = check_with_item(&store, 40_000);
    applied(&exec(&store, &tender(check, 40_000, "CASH")));
    applied(&exec(&store, &close(check)));

    let result = exec_with(&store, &events, &reopen(check));

    applied(&result);
    let done =
        OrderCheckReopenResult::result_from(result.result.as_ref()).expect("a reopen result");
    assert!(!done.folio_reversed);
    assert_eq!((done.folio_num, done.reversed_lines), (0, 0));
    assert!(store.state().orders.folio.is_empty());
    assert_eq!(events.all()[0].1, codes::CHECK_REOPEN);
}

#[test]
fn a_reopen_of_an_open_or_unknown_check_is_refused() {
    let store = FakeStore::new();
    let events = Arc::new(RecordingEvents::default());
    let open = check_with_item(&store, 10_000);

    let not_closed = exec_with(&store, &events, &reopen(open));
    let unknown = exec_with(&store, &events, &reopen(9_999));

    assert_eq!(not_closed.reason.as_deref(), Some(money::CHECK_NOT_CLOSED));
    assert_eq!(
        unknown.reason.as_deref(),
        Some(order_command_reasons::CHECK_NOT_FOUND)
    );
    assert!(events.all().is_empty());
}

#[test]
fn a_folio_guard_refuses_the_reopen_and_the_bill_stays_closed() {
    for reason in [
        money::FOLIO_REVERSE_REQUIRED,
        money::FOLIO_POST_MISSING,
        money::MEAL_PERIOD_UNKNOWN,
        "folio_closed",
        "room_no_post",
    ] {
        let store = FakeStore::new();
        let events = Arc::new(RecordingEvents::default());
        let check = room_charged_closed_bill(&store, 70_000);
        store.knobs().reopen_refusal = Some(reason.to_owned());

        let result = exec_with(&store, &events, &reopen(check));

        assert_eq!(result.status, CommandStatus::Rejected, "{reason}");
        assert_eq!(result.reason.as_deref(), Some(reason));
        assert_eq!(store.state().orders.checks[&(RVC, check)].status, 2);
        assert_eq!(folio_net(&store), dec(70_000));
        assert!(events.all().is_empty(), "{reason}");
    }
}

#[test]
fn an_invalid_reopen_payload_is_rejected_without_touching_the_store() {
    let store = FakeStore::new();
    let p = OrderCheckReopenPayload {
        rvc_no: RVC,
        check_no: 0,
        cashier: "mgr-1".into(),
    };

    let result = exec(&store, &on_check(m::CHECK_REOPEN, p.to_element(), 0));

    assert_eq!(result.status, CommandStatus::Rejected);
    assert!(
        result
            .reason
            .as_deref()
            .unwrap_or("")
            .starts_with(reasons::INVALID_PAYLOAD),
        "{:?}",
        result.reason
    );
    assert_eq!(count_calls(&store, "reopen"), 0);
}
