//! RT-2017 R6a: the recorded-wire diff of the money verbs. Every verb runs through the command
//! executor twice against a scripted TDS server, once with `sql_mode: legacy` and once with
//! `registry`. In registry mode the verb keeps the legacy connection and transaction; the registry
//! admits each statement before it is sent. So the two modes must send the same requests (the
//! server's own count: transaction control and the command log included) and the same statements
//! (text, parameter name, declared type, value, order), and end the same way.
//!
//! The fake answers every request with `DONE` and no row, so each verb sends its batch, finds no
//! status row and fails: that is the mid-verb failure the second test checks. Nothing is
//! committed: the store rolls back, the command log row is never written, in both modes.

use std::sync::{Arc, Mutex};

use dl_agent_pda_sync::commands::sqlreg::{COVERED_VERBS, SqlMode, WireCall, WireLog};
use dl_agent_pda_sync::commands::{ConfigSource, SiteCommandExecutor, SqlSiteCommandStore};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    MemberPointsBalancePayload, MoneyCardBalancePayload, MoneyCardIssuePayload,
    MoneyCardTopUpPayload, OrderCheckClosePayload, OrderCheckReopenPayload,
    OrderCheckVoidClosedPayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderDiscountApplyPayload, OrderDiscountRemovePayload, OrderFocSettlePayload,
    OrderGiftcardTenderPayload, OrderRoomChargePayload, OrderRoundingSetPayload,
    OrderTenderAddPayload, OrderTenderDepositPayload, OrderTenderForeignPayload,
    OrderTenderGiftcardPayload, OrderTenderRemovePayload, OrderTipAddPayload, SyncCommand,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_tds::fake::{FakeServer, Script};
use dl_uuid::Uuid;

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn fake() -> (FakeServer, ConfigSource) {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_POS;Encrypt=false;Connect Timeout=5;User ID=pda_sync;Password=p",
        srv.addr().port()
    );
    let cfg: dl_tds::Config = dsn.parse().expect("a connection string");
    (srv, Arc::new(move || Ok(cfg.clone())))
}

/// One command of every covered verb, with a payload that passes the verb's own checks.
fn commands() -> Vec<(&'static str, Json)> {
    let (rvc_no, check_no, cashier) = (5, 1001, "CASHIER1".to_owned());
    vec![
        (
            "order.tender_add",
            OrderTenderAddPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                payment_type: "CASH".into(),
                amount: d("100000"),
                tendered: d("100000"),
                ..Default::default()
            }
            .to_element(),
        ),
        (
            "order.tender_remove",
            OrderTenderRemovePayload {
                rvc_no,
                check_no,
                trn_seq: 3,
                cashier: cashier.clone(),
            }
            .to_element(),
        ),
        (
            "order.room_charge",
            OrderRoomChargePayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                room_no: "101".into(),
                folio_num: 9001,
                amount: d("250000"),
                ..Default::default()
            }
            .to_element(),
        ),
        (
            "order.check_close",
            OrderCheckClosePayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
            }
            .to_element(),
        ),
        (
            "order.check_reopen",
            OrderCheckReopenPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
            }
            .to_element(),
        ),
        (
            "order.check_void_closed",
            OrderCheckVoidClosedPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                reason: "wrong table".into(),
            }
            .to_element(),
        ),
        (
            "order.foc_settle",
            OrderFocSettlePayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                trn_code: 510,
                trn_sub: 1,
                amount: d("50000"),
                label: "FOC".into(),
                note: None,
            }
            .to_element(),
        ),
        (
            "order.giftcard_tender",
            OrderGiftcardTenderPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                card_id: "GC0001".into(),
                amount: d("50000"),
                note: None,
            }
            .to_element(),
        ),
        (
            "order.currency_tender",
            OrderCurrencyTenderPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                pay_base: d("250000"),
                base_cash: d("100000"),
                cr_code: 2,
                foreign_amount: d("10"),
                foreign_base: d("160000"),
                change_base: d("10000"),
                cap_to_due: false,
            }
            .to_element(),
        ),
        (
            "order.tender_foreign",
            OrderTenderForeignPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                cr_code: 2,
                pay_base: d("250000"),
                foreign_amount: d("10"),
                change_base: d("10000"),
                ex_rate: d("16000"),
                reference: None,
            }
            .to_element(),
        ),
        (
            "order.tender_giftcard",
            OrderTenderGiftcardPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                card_id: "GC0001".into(),
                amount: d("50000"),
                reference: Some("GC-1".into()),
            }
            .to_element(),
        ),
        (
            "order.tender_deposit",
            OrderTenderDepositPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                amount: d("50000"),
                reference: Some("DEP-1".into()),
                trn_code: None,
                trn_sub: None,
            }
            .to_element(),
        ),
        (
            "order.deposit_settle",
            OrderDepositSettlePayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                card_id: "GC0001".into(),
            }
            .to_element(),
        ),
        (
            "member.points_balance",
            MemberPointsBalancePayload {
                member_id: "M1".into(),
            }
            .to_element(),
        ),
        (
            "order.discount_apply",
            OrderDiscountApplyPayload {
                rvc_no,
                check_no,
                dsc_code: "D10".into(),
                percent: Some(d("10")),
                cashier: cashier.clone(),
                state_fingerprint: "x".into(),
                ..Default::default()
            }
            .to_element(),
        ),
        (
            "order.discount_remove",
            OrderDiscountRemovePayload {
                rvc_no,
                check_no,
                trn_seq: 4,
                cashier: cashier.clone(),
                state_fingerprint: "x".into(),
            }
            .to_element(),
        ),
        (
            "order.tip_add",
            OrderTipAddPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                amount: d("20000"),
            }
            .to_element(),
        ),
        (
            "order.rounding_set",
            OrderRoundingSetPayload {
                rvc_no,
                check_no,
                cashier: cashier.clone(),
                amount: Some(d("-500")),
            }
            .to_element(),
        ),
        (
            "moneycard.issue",
            MoneyCardIssuePayload {
                card_no: "MC0001".into(),
                holder_name: None,
                clerk: cashier.clone(),
            }
            .to_element(),
        ),
        (
            "moneycard.topup",
            MoneyCardTopUpPayload {
                rvc_no,
                card_no: "MC0001".into(),
                amount: d("300000"),
                clerk: cashier.clone(),
                check_no: None,
            }
            .to_element(),
        ),
        (
            "moneycard.pay",
            MoneyCardTopUpPayload {
                rvc_no,
                card_no: "MC0001".into(),
                amount: d("120000"),
                clerk: cashier.clone(),
                check_no: Some(9001),
            }
            .to_element(),
        ),
        (
            "moneycard.payvoid",
            MoneyCardTopUpPayload {
                rvc_no,
                card_no: "MC0001".into(),
                amount: d("120000"),
                clerk: cashier.clone(),
                check_no: Some(9001),
            }
            .to_element(),
        ),
        (
            "moneycard.balance",
            MoneyCardBalancePayload {
                card_no: "MC0001".into(),
                limit: 20,
                before: None,
            }
            .to_element(),
        ),
    ]
}

fn command(type_: &str, payload: Json) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.into(),
        aggregate_key: String::new(),
        expected_hash: None,
        payload,
        created_by: "cloud".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

struct Outcome {
    wire: Vec<WireCall>,
    result: String,
    requests: usize,
}

fn run(mode: SqlMode, type_: &str, payload: &Json) -> Outcome {
    let (srv, config) = fake();
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(
        SqlSiteCommandStore::new(config)
            .with_sql_mode(mode)
            .with_wire_recorder(Arc::clone(&wire)),
    );
    let executor = SiteCommandExecutor::new(store.clone(), SystemClock::shared(), &Logger::none())
        .with_money_card_reads(store);
    let result = match executor.execute(&command(type_, payload.clone()), &Ctx::background()) {
        Ok(r) => format!("{:?} {:?}", r.status, r.reason),
        Err(e) => format!("error: {e}"),
    };
    let wire = wire.lock().unwrap().clone();
    let requests = srv.attempts().iter().map(|a| a.requests).sum();
    Outcome {
        wire,
        result,
        requests,
    }
}

#[test]
fn recorded_wire_legacy_equals_registry_for_every_money_verb() {
    let all = commands();
    let mut types: Vec<&str> = all.iter().map(|(t, _)| *t).collect();
    types.sort_unstable();
    let mut covered = COVERED_VERBS.to_vec();
    covered.sort_unstable();
    assert_eq!(types, covered, "one scenario per covered verb");
    let mut statements = 0;
    for (type_, payload) in &all {
        let legacy = run(SqlMode::Legacy, type_, payload);
        let registry = run(SqlMode::Registry, type_, payload);
        assert!(
            !legacy.wire.is_empty(),
            "{type_}: sent nothing ({})",
            legacy.result
        );
        assert_eq!(legacy.result, registry.result, "{type_}: outcomes differ");
        assert!(
            !registry.result.contains("registry:"),
            "{type_}: the registry refused a statement: {}",
            registry.result
        );
        assert_eq!(legacy.wire, registry.wire, "{type_}: the statements differ");
        // The server side: the same connection, the same transaction control and log row in
        // both modes, so the request counts are equal (the registry adds no request).
        assert_eq!(
            legacy.requests, registry.requests,
            "{type_}: requests at the server"
        );
        statements += legacy.wire.len();
    }
    eprintln!("{statements} statements compared over {} verbs", all.len());
}

#[test]
fn a_failure_after_the_batch_was_sent_commits_nothing_in_registry_mode() {
    // order.tender_add: BEGIN, the command log lock, the tender batch (sent and admitted), then the
    // batch answers no status row and the verb fails. What reaches the server is BEGIN, the log
    // read, the batch and the rollback: never the log row insert, never a COMMIT.
    let (_, payload) = commands().remove(0);
    let out = run(SqlMode::Registry, "order.tender_add", &payload);
    assert!(out.result.starts_with("error:"), "{}", out.result);
    assert_eq!(
        out.wire.len(),
        1,
        "the batch alone is a statement of the verb"
    );
    assert_eq!(
        out.requests, 4,
        "BEGIN, log read, batch, ROLLBACK (no log row, no COMMIT)"
    );
}
