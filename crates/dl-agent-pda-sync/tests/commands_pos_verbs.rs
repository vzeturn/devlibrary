//! The RT-2107 POS verbs (gift card, foreign currency, deposit, points) through the executor on the in-memory fake: a
//! tender answers with the check and the posted line, a refusal writes nothing, a bad payload never reaches the store.

mod commands_support;

use std::sync::Arc;

use dl_agent_pda_sync::commands::SiteCommandExecutor;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, MemberPointsBalancePayload, OrderCheckOpenPayload, OrderCheckResult,
    OrderCurrencyTenderPayload, OrderDepositSettlePayload, OrderGiftcardTenderPayload,
    OrderItemPostPayload, OrderTenderDepositPayload, OrderTenderForeignPayload,
    OrderTenderGiftcardPayload, SyncCommand, SyncCommandResult, money_command_types as m,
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

fn gift(check: i64, card: &str, amount: i64) -> SyncCommand {
    let p = OrderGiftcardTenderPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        card_id: card.into(),
        amount: dec(amount),
        note: None,
    };
    command(
        m::GIFTCARD_TENDER,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

fn currency(check: i64, pay: i64, cash: i64, foreign_base: i64, change: i64) -> SyncCommand {
    let p = OrderCurrencyTenderPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        pay_base: dec(pay),
        base_cash: dec(cash),
        cr_code: 2,
        foreign_amount: dec(10),
        foreign_base: dec(foreign_base),
        change_base: dec(change),
        cap_to_due: false,
    };
    command(
        m::CURRENCY_TENDER,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

fn deposit(check: i64, card: &str) -> SyncCommand {
    let p = OrderDepositSettlePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        card_id: card.into(),
    };
    command(
        m::DEPOSIT_SETTLE,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

fn points(member: &str) -> SyncCommand {
    let p = MemberPointsBalancePayload {
        member_id: member.into(),
    };
    command(
        m::POINTS_BALANCE,
        p.to_element(),
        format!("member:{member}"),
    )
}

fn calls(store: &FakeStore, prefix: &str) -> usize {
    store
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

// ---- gift card

#[test]
fn a_gift_card_tender_answers_with_the_posted_line_and_a_replay_with_the_log() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let c = gift(check, "GC0001", 100_000);
    let first = exec(&store, &c);
    let replay = exec(&store, &c);
    assert_eq!(first.status, CommandStatus::Applied, "{:?}", first.reason);
    let line = OrderCheckResult::result_from(first.result.as_ref()).and_then(|r| r.trn_seq);
    assert!(line.is_some_and(|s| s > 0));
    assert_eq!(replay, first);
    assert_eq!(calls(&store, "giftcard"), 1);
}

#[test]
fn a_gift_card_refusal_carries_its_reason() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let empty = exec(&store, &gift(check, "EMPTY", 1_000));
    let over = exec(&store, &gift(check, "GC0001", 600_000));
    assert_eq!(empty.status, CommandStatus::Rejected);
    assert_eq!(empty.reason.as_deref(), Some("giftcard_no_balance"));
    assert_eq!(over.reason.as_deref(), Some("giftcard_insufficient"));
}

#[test]
fn a_bad_gift_card_payload_never_reaches_the_store() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    assert_eq!(
        exec(&store, &gift(check, "  ", 1_000)).status,
        CommandStatus::Rejected
    );
    assert_eq!(
        exec(&store, &gift(check, "GC0001", 0)).status,
        CommandStatus::Rejected
    );
    assert_eq!(calls(&store, "giftcard"), 0);
}

#[test]
fn a_gift_card_on_an_unknown_check_is_refused() {
    let store = FakeStore::new();
    assert_eq!(
        exec(&store, &gift(999_999, "GC0001", 100)).status,
        CommandStatus::Rejected
    );
}

// ---- foreign currency

#[test]
fn a_currency_tender_posts_when_the_parts_add_up() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let r = exec(&store, &currency(check, 250_000, 100_000, 160_000, 10_000));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(calls(&store, "currency"), 1);
}

/// Sample taken from azolo-pda-order 1857fc0a (`wire_fx.rs`), RT-2973; the check number is filled in.
fn cloud_foreign(check: i64, pay: i64, change: i64) -> SyncCommand {
    let json = format!(
        r#"{{"rvc_no":{RVC},"check_no":{check},"cashier":"clerk-7","cr_code":2,"pay_base":{pay},"foreign_amount":10,"change_base":{change},"ex_rate":25000,"reference":"USD"}}"#
    );
    let p = OrderTenderForeignPayload::from_json(&json).expect("the cloud payload decodes");
    command(
        m::TENDER_FOREIGN,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

#[test]
fn tender_foreign_and_currency_tender_reach_the_same_handler() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let r = exec(&store, &cloud_foreign(check, 250_000, 0));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(calls(&store, "currency"), 1);
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let r = exec(&store, &currency(check, 250_000, 0, 250_000, 0));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(calls(&store, "currency"), 1);
}

#[test]
fn tender_foreign_above_the_due_reaches_the_handler_with_the_cap_flag() {
    // RT-3820: foreign cash worth more than the due is no longer refused before the store; the batch writes the change.
    let store = FakeStore::new();
    let check = check_with_item(&store, 30_000);
    let r = exec(&store, &cloud_foreign(check, 45_400, 0));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(calls(&store, "currency"), 1);
}

#[test]
fn a_bad_tender_foreign_payload_never_reaches_the_store() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let mut c = cloud_foreign(check, 250_000, 0);
    c.payload = Json::Null;
    let r = exec(&store, &c);
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(calls(&store, "currency"), 0);
}

#[test]
fn an_unbalanced_currency_tender_is_refused() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let r = exec(&store, &currency(check, 250_000, 100_000, 100_000, 0));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some("tender_unbalanced"));
}

#[test]
fn a_bad_currency_payload_never_reaches_the_store() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let mut c = currency(check, 250_000, 100_000, 150_000, 0);
    c.payload = OrderCurrencyTenderPayload {
        cr_code: 1,
        ..OrderCurrencyTenderPayload::from_element(&c.payload).expect("payload")
    }
    .to_element();
    assert_eq!(exec(&store, &c).status, CommandStatus::Rejected);
    assert_eq!(calls(&store, "currency"), 0);
}

// ---- deposit

#[test]
fn a_deposit_settle_answers_with_the_check_and_zero_rows_is_still_applied() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let taken = exec(&store, &deposit(check, "GC0001"));
    let same = exec(&store, &deposit(check, "SAME"));
    assert_eq!(taken.status, CommandStatus::Applied, "{:?}", taken.reason);
    assert_eq!(same.status, CommandStatus::Applied, "{:?}", same.reason);
    assert_eq!(calls(&store, "deposit"), 2);
}

#[test]
fn a_card_under_its_limit_refuses_the_deposit() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let r = exec(&store, &deposit(check, "NOLIMIT"));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some("card_under_limit"));
}

#[test]
fn a_bad_deposit_payload_never_reaches_the_store() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    assert_eq!(
        exec(&store, &deposit(check, " ")).status,
        CommandStatus::Rejected
    );
    assert_eq!(calls(&store, "deposit"), 0);
}

// ---- member points

#[test]
fn the_points_balance_is_read_and_nothing_is_written() {
    let store = FakeStore::new();
    let r = exec(&store, &points("M1"));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let body = r.result.expect("a result").to_string();
    assert!(body.contains("125.50"), "{body}");
    assert!(body.contains("M1"), "{body}");
}

#[test]
fn an_unknown_member_is_refused_and_a_blank_id_never_reaches_the_store() {
    let store = FakeStore::new();
    let unknown = exec(&store, &points("M9"));
    assert_eq!(unknown.reason.as_deref(), Some("member_not_found"));
    assert_eq!(exec(&store, &points("  ")).status, CommandStatus::Rejected);
    assert_eq!(calls(&store, "points"), 1);
}

// ---- deposit tender (RT-3816)

fn deposit_tender(check: i64, amount: i64, trn_code: Option<i32>) -> SyncCommand {
    let p = OrderTenderDepositPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        amount: dec(amount),
        reference: Some("DEP-1".into()),
        trn_code,
        trn_sub: None,
    };
    command(
        m::TENDER_DEPOSIT,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

#[test]
fn a_deposit_tender_answers_with_the_posted_line_and_a_replay_writes_once() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let c = deposit_tender(check, 100_000, None);
    let first = exec(&store, &c);
    let replay = exec(&store, &c);
    assert_eq!(first.status, CommandStatus::Applied, "{:?}", first.reason);
    let line = OrderCheckResult::result_from(first.result.as_ref()).and_then(|r| r.trn_seq);
    assert!(line.is_some_and(|s| s > 0));
    assert_eq!(replay, first);
    assert_eq!(calls(&store, "deposit_tender"), 1);
}

#[test]
fn a_deposit_tender_above_the_due_or_without_a_tender_code_is_refused() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let over = exec(&store, &deposit_tender(check, 2_000_000, None));
    let unconfigured = exec(&store, &deposit_tender(check, 1_000, Some(150)));
    assert_eq!(over.status, CommandStatus::Rejected);
    assert_eq!(over.reason.as_deref(), Some("amount_exceeds_due"));
    assert_eq!(
        unconfigured.reason.as_deref(),
        Some("tender_not_configured")
    );
}

#[test]
fn a_bad_deposit_tender_payload_or_check_is_refused() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    assert_eq!(
        exec(&store, &deposit_tender(check, 0, None)).status,
        CommandStatus::Rejected
    );
    assert_eq!(calls(&store, "deposit_tender"), 0);
    let unknown = exec(&store, &deposit_tender(999_999, 100, None));
    assert_eq!(unknown.status, CommandStatus::Rejected);
}

#[test]
fn the_deposit_tender_verb_is_advertised() {
    assert!(
        dl_agent_pda_sync::commands::runnable_order_types()
            .iter()
            .any(|t| t == "order.tender_deposit")
    );
}

// ---- RT-3818 order.tender_giftcard

fn tender_giftcard(check: i64, card: &str, amount: i64) -> SyncCommand {
    let p = OrderTenderGiftcardPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: "clerk-7".into(),
        card_id: card.into(),
        amount: dec(amount),
        reference: Some("GC-1".into()),
    };
    command(
        m::TENDER_GIFTCARD,
        p.to_element(),
        format!("check:{RVC}:{check}"),
    )
}

#[test]
fn a_tender_giftcard_posts_the_line_and_a_replay_writes_once() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let c = tender_giftcard(check, "GC0001", 100_000);
    let first = exec(&store, &c);
    let replay = exec(&store, &c);
    assert_eq!(first.status, CommandStatus::Applied, "{:?}", first.reason);
    let line = OrderCheckResult::result_from(first.result.as_ref()).and_then(|r| r.trn_seq);
    assert!(line.is_some_and(|s| s > 0));
    assert_eq!(replay, first);
    assert_eq!(calls(&store, "giftcard"), 1);
}

#[test]
fn a_tender_giftcard_over_the_balance_is_refused_with_the_giftcard_reasons() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    let over = exec(&store, &tender_giftcard(check, "GC0001", 600_000));
    assert_eq!(over.status, CommandStatus::Rejected);
    assert_eq!(over.reason.as_deref(), Some("giftcard_insufficient"));
    let empty = exec(&store, &tender_giftcard(check, "EMPTY", 1_000));
    assert_eq!(empty.reason.as_deref(), Some("giftcard_no_balance"));
}

#[test]
fn a_bad_tender_giftcard_payload_never_reaches_the_store() {
    let store = FakeStore::new();
    let check = check_with_item(&store, 250_000);
    for c in [
        tender_giftcard(check, "  ", 1_000),
        tender_giftcard(check, "GC0001", 0),
    ] {
        assert_eq!(exec(&store, &c).status, CommandStatus::Rejected);
    }
    assert_eq!(calls(&store, "giftcard"), 0);
}

#[test]
fn the_tender_giftcard_verb_is_advertised() {
    assert!(
        dl_agent_pda_sync::commands::runnable_order_types()
            .iter()
            .any(|t| t == "order.tender_giftcard")
    );
}
