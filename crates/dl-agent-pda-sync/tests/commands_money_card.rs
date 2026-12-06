//! The money card verbs (RT-1558 S033b, ADR 0208) through the executor on the in-memory fake:
//! an issue opens the card once per command id and refuses an open card, a top-up books type
//! 101 then 102 on it, the store's gates refuse both, a bad payload or a holder name without a
//! TCVN3 form writes nothing, a missing grant is the terminal grants reject, the balance read
//! writes no log row, none of them is an order verb, and the log never carries a card number,
//! a holder name or an amount. The SQL text is pinned in the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, Throw, clock};
use dl_agent_pda_sync::commands::{
    MoneyCardRead, MoneyCardSource, SiteCommandExecutor, is_order_verb, reasons,
    runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, MoneyCardBalancePayload, MoneyCardBalanceResult, MoneyCardIssuePayload,
    MoneyCardStoreAccount, MoneyCardStoreEntry, MoneyCardTopUpPayload, MoneyCardTopUpResult,
    SyncCommand, SyncCommandResult, money_card_reasons as mc, money_card_types as t,
    order_command_reasons,
};
use dl_agent_pda_sync::reporting::{Level, Logger, LoggerConfig, MemorySink};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const CARD: &str = "MC774411";

#[derive(Default)]
struct FakeSource {
    read: Mutex<Option<MoneyCardRead>>,
    calls: Mutex<Vec<MoneyCardBalancePayload>>,
}

impl MoneyCardSource for FakeSource {
    fn balance(
        &self,
        p: &MoneyCardBalancePayload,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<MoneyCardRead> {
        self.calls.lock().unwrap().push(p.clone());
        Ok(self.read.lock().unwrap().clone().unwrap_or_default())
    }
}

fn memory_logger() -> (Logger, Arc<MemorySink>) {
    let sink = Arc::new(MemorySink::default());
    let log = Logger::new(LoggerConfig {
        minimum: Level::Verbose,
        sinks: vec![(sink.clone(), Level::Verbose)],
        ..LoggerConfig::default()
    });
    (log, sink)
}

fn execute(
    store: &Arc<FakeStore>,
    source: Option<Arc<FakeSource>>,
    log: &Logger,
    c: &SyncCommand,
) -> SyncCommandResult {
    let mut e = SiteCommandExecutor::new(store.clone(), clock(1_794_729_600), log);
    if let Some(s) = source {
        e = e.with_money_card_reads(s);
    }
    e.execute(c, &Ctx::background()).expect("the command runs")
}

fn exec(store: &Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    execute(store, None, &Logger::none(), c)
}

fn command(type_: &str, json: String, aggregate_key: String) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.to_owned(),
        aggregate_key,
        expected_hash: None,
        payload: stj::parse(&json).unwrap(),
        created_by: "payments:money_card".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn issue(card: &str, holder: Option<&str>) -> SyncCommand {
    let p = MoneyCardIssuePayload {
        card_no: card.into(),
        holder_name: holder.map(str::to_owned),
        clerk: "C07".into(),
    };
    command(
        t::ISSUE,
        p.to_json(),
        MoneyCardIssuePayload::aggregate_key(card),
    )
}

fn top_up(card: &str, amount: i64) -> SyncCommand {
    let p = MoneyCardTopUpPayload {
        rvc_no: 3,
        card_no: card.into(),
        amount: Decimal::from(amount),
        clerk: "C07".into(),
        check_no: None,
    };
    command(
        t::TOPUP,
        p.to_json(),
        MoneyCardTopUpPayload::aggregate_key(card),
    )
}

fn pay_cmd(type_: &str, card: &str, amount: i64, check: Option<i64>) -> SyncCommand {
    let p = MoneyCardTopUpPayload {
        rvc_no: 3,
        card_no: card.into(),
        amount: Decimal::from(amount),
        clerk: "C07".into(),
        check_no: check,
    };
    command(
        type_,
        p.to_json(),
        MoneyCardTopUpPayload::aggregate_key(card),
    )
}

fn balance(card: &str) -> SyncCommand {
    let p = MoneyCardBalancePayload {
        card_no: card.into(),
        limit: 20,
        before: None,
    };
    command(
        t::BALANCE,
        p.to_json(),
        MoneyCardBalancePayload::aggregate_key(Uuid::new_v4()),
    )
}

fn refused(r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected, "{:?}", r.reason);
    assert_eq!(r.reason.as_deref(), Some(reason));
}

#[test]
fn an_issue_opens_the_card_once_per_command_id_and_refuses_an_open_card() {
    let store = FakeStore::new();
    let c = issue(CARD, Some("Nguyễn An"));

    let r = exec(&store, &c);

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let account = MoneyCardStoreAccount::from_value(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(account.card_no, CARD);
    assert_eq!(account.account_id, "GCARD0132680704580");
    assert_eq!((account.status, account.balance), (0, Decimal::ZERO));
    assert_eq!(account.holder_name.as_deref(), Some("Nguyễn An"));
    assert!(store.logged(c.command_id));

    let again = exec(&store, &c);
    assert_eq!(again.status, CommandStatus::Applied);
    assert_eq!(
        again.result.as_ref().unwrap().to_string(),
        r.result.as_ref().unwrap().to_string()
    );
    assert_eq!(
        store.work_runs(),
        1,
        "a replay answers from the command log"
    );

    refused(&exec(&store, &issue(CARD, None)), mc::EXISTS);
    assert_eq!(store.state().money_cards.accounts.len(), 1);
}

#[test]
fn a_top_up_books_101_then_102_on_the_card_and_answers_the_balance() {
    let store = FakeStore::new();
    exec(&store, &issue(CARD, None));

    let first = exec(&store, &top_up(CARD, 500_000));
    let second = exec(&store, &top_up(CARD, 250_000));

    let a = MoneyCardTopUpResult::from_value(first.result.as_ref().unwrap()).unwrap();
    let b = MoneyCardTopUpResult::from_value(second.result.as_ref().unwrap()).unwrap();
    assert_eq!((a.trn_type, a.balance), (101, Decimal::from(500_000i64)));
    assert_eq!((b.trn_type, b.balance), (102, Decimal::from(750_000i64)));
    assert_eq!((b.rvc_no, b.card_no.as_str()), (3, CARD));
    assert!(b.trn_seq > a.trn_seq);
    let book = store.state().money_cards.clone();
    assert_eq!(book.trns.len(), 2);
    assert!(book.trns.iter().all(|t| t.cashier == "C07" && t.rvc == 3));
}

#[test]
fn a_top_up_of_an_unknown_card_is_refused_and_books_nothing() {
    let store = FakeStore::new();
    refused(&exec(&store, &top_up(CARD, 100_000)), mc::NOT_FOUND);
    assert!(store.state().money_cards.trns.is_empty());
}

#[test]
fn the_store_gates_refuse_every_write() {
    for gate in [mc::TABLES_MISSING, mc::MODE_OFF, mc::REMOTE_MODE] {
        let store = FakeStore::new();
        store.state().money_cards.mode_refusal = Some(gate.to_owned());
        refused(&exec(&store, &issue(CARD, None)), gate);
        refused(&exec(&store, &top_up(CARD, 100_000)), gate);
        let book = store.state().money_cards.clone();
        assert!(book.accounts.is_empty() && book.trns.is_empty(), "{gate}");
    }
}

#[test]
fn a_bad_payload_or_a_holder_name_without_tcvn3_form_writes_nothing() {
    let store = FakeStore::new();
    for c in [
        issue("  ", None),
        issue("MC 01", None),
        top_up(CARD, 0),
        top_up(CARD, -1),
    ] {
        let r = exec(&store, &c);
        assert_eq!(r.status, CommandStatus::Rejected);
        assert!(
            r.reason
                .as_deref()
                .unwrap()
                .starts_with(reasons::INVALID_PAYLOAD),
            "{:?}",
            r.reason
        );
    }
    refused(
        &exec(&store, &issue(CARD, Some("Lý 李"))),
        mc::TEXT_UNSUPPORTED,
    );
    assert_eq!(store.work_runs(), 0);
}

#[test]
fn a_permission_denied_error_is_the_terminal_grants_reject_and_writes_nothing() {
    for (number, c) in [(229, issue(CARD, None)), (230, top_up(CARD, 100_000))] {
        let store = FakeStore::new();
        if c.type_ == t::TOPUP {
            exec(&store, &issue(CARD, None));
        }
        let before = store.state().money_cards.clone();
        store.knobs().throw_in_work = Some(Throw::Sql(
            number,
            "The INSERT permission was denied on the object 'MoneyCardTrn'".into(),
        ));
        refused(&exec(&store, &c), order_command_reasons::SQL_GRANTS_MISSING);
        assert!(!store.logged(c.command_id));
        let after = store.state().money_cards.clone();
        assert_eq!((after.accounts, after.trns), (before.accounts, before.trns));
    }
}

#[test]
fn the_balance_read_answers_the_card_or_the_refusal_and_writes_no_log_row() {
    let store = FakeStore::new();
    refused(&exec(&store, &balance(CARD)), reasons::UNKNOWN_TYPE);

    let found = MoneyCardBalanceResult {
        account: MoneyCardStoreAccount {
            card_no: CARD.into(),
            account_id: "GCARD0132680704580".into(),
            status: 0,
            balance: Decimal::from(350_000i64),
            holder_name: None,
            created_at: None,
            created_by: None,
        },
        entries: vec![MoneyCardStoreEntry {
            trn_seq: 41,
            trn_type: 101,
            amount: Decimal::from(350_000i64),
            balance_after: Decimal::from(350_000i64),
            trn_time: "2026-11-29T09:05:00".into(),
            rvc: Some(3),
            check_no: None,
            cashier: Some("C07".into()),
        }],
    };
    let source = Arc::new(FakeSource::default());
    *source.read.lock().unwrap() = Some(MoneyCardRead::found(found.clone()));
    let c = balance(&format!(" {CARD} "));
    let r = execute(&store, Some(source.clone()), &Logger::none(), &c);
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        MoneyCardBalanceResult::from_value(r.result.as_ref().unwrap()).unwrap(),
        found
    );
    assert_eq!(source.calls.lock().unwrap().len(), 1);
    assert_eq!((store.runs(), store.logged(c.command_id)), (0, false));

    *source.read.lock().unwrap() = Some(MoneyCardRead::refused(mc::NOT_FOUND));
    refused(
        &execute(
            &store,
            Some(source.clone()),
            &Logger::none(),
            &balance(CARD),
        ),
        mc::NOT_FOUND,
    );

    let bad = command(
        t::BALANCE,
        r#"{"card_no":"MC1","limit":0}"#.into(),
        "moneycard-read:x".into(),
    );
    let r = execute(&store, Some(source.clone()), &Logger::none(), &bad);
    assert!(
        r.reason
            .as_deref()
            .unwrap()
            .starts_with(reasons::INVALID_PAYLOAD)
    );
    assert_eq!(source.calls.lock().unwrap().len(), 2);
}

#[test]
fn the_money_card_verbs_are_not_order_verbs_but_are_advertised() {
    let advertised = runnable_order_types();
    for v in t::ALL {
        assert!(!is_order_verb(v), "{v}");
        assert!(advertised.iter().any(|a| a == v), "{v}");
    }
}

#[test]
fn the_log_carries_the_command_never_the_card_the_holder_or_the_amount() {
    let (log, sink) = memory_logger();
    let store = FakeStore::new();
    let source = Arc::new(FakeSource::default());
    *source.read.lock().unwrap() = Some(MoneyCardRead::refused(mc::NOT_FOUND));
    for c in [
        issue(CARD, Some("Nguyễn An")),
        top_up(CARD, 987_654),
        issue(CARD, None),
        balance(CARD),
    ] {
        execute(&store, Some(source.clone()), &log, &c);
    }

    let lines: Vec<String> = sink.events().iter().map(|e| e.render_message()).collect();
    assert!(lines.iter().any(|l| l.contains(mc::EXISTS)), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains(t::TOPUP)), "{lines:?}");
    assert!(
        !lines.iter().any(|l| l.contains("774411")
            || l.contains("Nguy")
            || l.contains("987654")
            || l.contains("987,654")
            || l.contains("GCARD")),
        "{lines:?}"
    );
}

#[test]
fn a_top_up_on_a_check_needs_an_open_check_and_books_its_number() {
    let store = FakeStore::new();
    exec(&store, &issue(CARD, None));
    refused(
        &exec(&store, &pay_cmd(t::TOPUP, CARD, 100_000, Some(77))),
        mc::CHECK_NOT_OPEN,
    );
    store.state().money_cards.open_checks.push((3, 77));
    let r = exec(&store, &pay_cmd(t::TOPUP, CARD, 100_000, Some(77)));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(store.state().money_cards.trns[0].check_no, 77);
}

#[test]
fn a_payment_debits_the_card_on_the_check_and_a_give_back_returns_at_most_what_was_paid() {
    let store = FakeStore::new();
    exec(&store, &issue(CARD, None));
    exec(&store, &top_up(CARD, 500_000));
    store.state().money_cards.open_checks.push((3, 77));

    let paid = exec(&store, &pay_cmd(t::PAY, CARD, 200_000, Some(77)));
    let a = MoneyCardTopUpResult::from_value(paid.result.as_ref().unwrap()).unwrap();
    assert_eq!((a.trn_type, a.balance), (301, Decimal::from(300_000i64)));
    let last = store.state().money_cards.trns.last().cloned().unwrap();
    assert_eq!(
        (last.check_no, last.amount),
        (77, Decimal::from(-200_000i64))
    );

    refused(
        &exec(&store, &pay_cmd(t::PAYVOID, CARD, 250_000, Some(77))),
        mc::NOTHING_TO_REVERSE,
    );
    let back = exec(&store, &pay_cmd(t::PAYVOID, CARD, 200_000, Some(77)));
    let b = MoneyCardTopUpResult::from_value(back.result.as_ref().unwrap()).unwrap();
    assert_eq!(b.balance, Decimal::from(500_000i64));
    refused(
        &exec(&store, &pay_cmd(t::PAYVOID, CARD, 1, Some(77))),
        mc::NOTHING_TO_REVERSE,
    );
}

#[test]
fn a_payment_is_refused_without_a_check_an_open_check_or_enough_balance_and_writes_nothing() {
    let store = FakeStore::new();
    exec(&store, &issue(CARD, None));
    exec(&store, &top_up(CARD, 100_000));
    let before = store.state().money_cards.trns.len();
    refused(
        &exec(&store, &pay_cmd(t::PAY, CARD, 1, None)),
        mc::CHECK_REQUIRED,
    );
    refused(
        &exec(&store, &pay_cmd(t::PAY, CARD, 1, Some(77))),
        mc::CHECK_NOT_OPEN,
    );
    store.state().money_cards.open_checks.push((3, 77));
    refused(
        &exec(&store, &pay_cmd(t::PAY, CARD, 100_001, Some(77))),
        mc::INSUFFICIENT,
    );
    refused(
        &exec(&store, &pay_cmd(t::PAY, "NOPE", 1, Some(77))),
        mc::NOT_FOUND,
    );
    assert_eq!(store.state().money_cards.trns.len(), before);
}
