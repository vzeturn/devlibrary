//! RT-2017 R6b: the recorded-wire diff of the txn, FO post, A/R and the two read verbs, as for
//! the money verbs of R6a (`registry_money_wire.rs`): each verb runs through the command executor
//! in `sql_mode: legacy` and `registry` against a scripted TDS server that answers every request
//! with `DONE` and no row. Both modes must send the same requests (the server's count, transaction
//! control and the command log included) and the same statements, and end the same way. Every verb
//! stops at its first read that needs a row: that is the mid-verb failure, and nothing commits.

use std::sync::{Arc, Mutex};

use dl_agent_pda_sync::commands::order_residue::source_of;
use dl_agent_pda_sync::commands::sqlreg::{R6B_VERBS, SqlMode, WireCall, WireLog};
use dl_agent_pda_sync::commands::{
    ConfigSource, SiteCommandExecutor, SqlSiteCommandStore, stock_source_of,
};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::mapping::{CatalogRowMapper, MapperOptions};
use dl_agent_pda_sync::contracts::time::TimeZone;
use dl_agent_pda_sync::contracts::wire::{
    PosOrderResiduePayload, PosStockBalancePayload, SyncCommand, TxnArFolioTransferPayload,
    TxnArPostInvoicePayload, TxnArUnapplyPayload, TxnCashPayload, TxnCounterFloor,
    TxnCountersPayload, TxnFoPostBatchPayload, TxnFoPostLine, TxnRoomChargePayload,
    TxnRoomChargeVoidPayload, TxnShiftPayload, txn_ar_correction_scope, txn_ar_post_scope,
    txn_fo_post_scope,
};
use dl_agent_pda_sync::contracts::{SyncCatalog, WireJson};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_tds::fake::{FakeServer, Script};
use dl_uuid::Uuid;

const RVC: i32 = 4;
const CHECK: i64 = 9001;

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

fn mapper() -> Arc<CatalogRowMapper> {
    Arc::new(CatalogRowMapper::new(
        SyncCatalog::load().unwrap().clone(),
        MapperOptions::new(TimeZone::fixed("UTC", 0)),
    ))
}

fn fo_line() -> TxnFoPostLine {
    let mut sts = vec![String::new(); 7];
    sts.push(RVC.to_string());
    TxnFoPostLine {
        trn_code: 12,
        trn_sub_code: 3,
        ref_number: CHECK.to_string(),
        amount: d("100000"),
        sub_amount: d("100000"),
        count: 1,
        meal_period: 1,
        comment: "POS 3".into(),
        origin_amount: d("100000"),
        origin_currency: "VND".into(),
        ex_rate: Decimal::ONE,
        sts_codes: sts,
        ..TxnFoPostLine::default()
    }
}

/// One command of every R6b verb, with a payload that passes the verb's own checks.
fn commands() -> Vec<(&'static str, Json)> {
    let shift = TxnShiftPayload {
        shift_key: 77,
        version: 1,
        rvc: RVC,
        cashier: "cashier-1".into(),
        start_time: "2026-11-24T08:00:00".into(),
        open_date: "2026-11-24T00:00:00".into(),
        shift_status: 1,
        cash_open: d("2000000"),
        cash_in: Decimal::ZERO,
        cash_out: Decimal::ZERO,
        cash_end: None,
        end_time: None,
        close_date: None,
        notes: None,
        money: Some(Vec::new()),
        actor: "cashier-1".into(),
    };
    let close = TxnShiftPayload {
        shift_status: 2,
        cash_end: Some(d("2000000")),
        end_time: Some("2026-11-24T17:00:00".into()),
        close_date: Some("2026-11-24T00:00:00".into()),
        ..shift.clone()
    };
    let cash = TxnCashPayload {
        shift_key: 77,
        version: 2,
        movement_key: 1,
        rvc: RVC,
        cashier: "cashier-1".into(),
        amount: d("50000"),
        reason: "float".into(),
        business_date: "2026-11-24T00:00:00".into(),
        at: "2026-11-24T10:30:15".into(),
        shift_cash_in: d("50000"),
        shift_cash_out: Decimal::ZERO,
        actor: "cashier-1".into(),
    };
    let snapshot = format!(
        r#"{{"scope":"bill","scope_key":{CHECK},"version":1,"tables":[{{"table":"TmpInvoice","rows":[{{"CheckNo":{CHECK}}}]}},{{"table":"TmpTrn","rows":[]}},{{"table":"TmpPayment","rows":[]}},{{"table":"Invoice","rows":[]}},{{"table":"Trn","rows":[]}},{{"table":"Payment","rows":[]}}],"actor":"cashier-1"}}"#
    );
    let mut fo = TxnFoPostBatchPayload {
        rvc: RVC,
        check_no: CHECK,
        batch_no: 1,
        post_key: txn_fo_post_scope::post_key(RVC, CHECK, 1),
        reverses: None,
        folio_num: 5001,
        balance_code: "A".into(),
        offset: Decimal::ZERO,
        lines: vec![fo_line()],
        actor: "cashier".into(),
    };
    fo.offset = -fo.total();
    vec![
        ("txn.snapshot", stj::parse(&snapshot).unwrap()),
        ("txn.shift_open", shift.to_element()),
        ("txn.shift_close", close.to_element()),
        ("txn.cash_in", cash.to_element()),
        ("txn.cash_out", cash.to_element()),
        (
            "txn.counters",
            TxnCountersPayload {
                rvc_no: RVC,
                counters: vec![TxnCounterFloor {
                    name: "LastTrn".into(),
                    floor: 120,
                }],
                actor: "handover".into(),
            }
            .to_element(),
        ),
        (
            "txn.room_charge",
            TxnRoomChargePayload {
                rvc: RVC,
                check_no: CHECK,
                version: 1,
                room_no: "101".into(),
                folio_num: 0,
                trn_code: 9,
                trn_sub: 1,
                amount: d("250000"),
                meal_period: 0,
                comment: None,
                cashier: "AN".into(),
                at: "2026-11-24T10:15:00".into(),
                actor: "cloud".into(),
                link_code: None,
            }
            .to_element(),
        ),
        (
            "txn.room_charge_void",
            TxnRoomChargeVoidPayload {
                rvc: RVC,
                check_no: CHECK,
                version: 2,
                reason: "bill voided".into(),
                actor: "cloud".into(),
            }
            .to_element(),
        ),
        ("txn.fo_post_batch", fo.to_element()),
        (
            "txn.ar_post_invoice",
            TxnArPostInvoicePayload {
                rvc: RVC,
                check_no: CHECK,
                posting_id: 3,
                post_key: txn_ar_post_scope::post_key(RVC, CHECK, 3),
                reverses: None,
                account_no: 7001,
                reference: "INV-001".into(),
                amount: d("115500"),
                actor: "cashier".into(),
            }
            .to_element(),
        ),
        (
            "txn.ar_unapply",
            TxnArUnapplyPayload {
                rvc: RVC,
                correction_id: 1,
                correction_key: txn_ar_correction_scope::correction_key(RVC, 1),
                account_no: 7001,
                invoice_num: 31,
                payment_num: 41,
                amount: d("15500"),
                reason: "applied to the wrong invoice".into(),
                actor: "c1".into(),
                approver: "M1".into(),
            }
            .to_element(),
        ),
        (
            "txn.ar_folio_transfer",
            TxnArFolioTransferPayload {
                rvc: RVC,
                correction_id: 2,
                correction_key: txn_ar_correction_scope::correction_key(RVC, 2),
                reverses: None,
                from_account: 7001,
                to_account: 7002,
                invoice_num: 31,
                amount: d("115500"),
                reason: "billed to the parent company".into(),
                actor: "c1".into(),
            }
            .to_element(),
        ),
        (
            "pos.stock_balance",
            PosStockBalancePayload {
                store_code: 3,
                item_codes: vec!["A1".into(), "B2".into()],
                reason: None,
            }
            .to_element(),
        ),
        (
            "pos.order_residue",
            PosOrderResiduePayload {
                min_age_minutes: 120,
                reason: None,
            }
            .to_element(),
        ),
    ]
}

fn command(type_: &str, payload: Json) -> SyncCommand {
    SyncCommand {
        // The same id in both modes: a verb log row carries it on the wire.
        command_id: Uuid::from_u128(0x2017_6b00_0000_4000_8000_0000_0000_0001),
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
        .with_mapper(mapper())
        .with_stock_balance(stock_source_of(&store))
        .with_residue(source_of(&store));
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
fn recorded_wire_legacy_equals_registry_for_every_r6b_verb() {
    let all = commands();
    let mut types: Vec<&str> = all.iter().map(|(t, _)| *t).collect();
    types.sort_unstable();
    let mut covered = R6B_VERBS.to_vec();
    covered.sort_unstable();
    assert_eq!(types, covered, "one scenario per R6b verb");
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
        assert_eq!(
            legacy.requests, registry.requests,
            "{type_}: requests at the server"
        );
        statements += legacy.wire.len();
    }
    eprintln!("{statements} statements compared over {} verbs", all.len());
}

#[test]
fn a_txn_verb_that_fails_mid_transaction_commits_nothing_in_registry_mode() {
    // txn.fo_post_batch: BEGIN, the command log lock, the batch log lock (admitted), the
    // interface read (admitted) answers no row and the verb fails. The server sees no log row
    // and no COMMIT: the rollback ends the transaction.
    let (_, payload) = commands()
        .into_iter()
        .find(|(t, _)| *t == "txn.fo_post_batch")
        .unwrap();
    let out = run(SqlMode::Registry, "txn.fo_post_batch", &payload);
    assert!(out.result.starts_with("error:"), "{}", out.result);
    let texts: Vec<&str> = out.wire.iter().map(|w| w.text.as_str()).collect();
    assert!(
        texts
            .iter()
            .all(|t| !t.contains("COMMIT") && !t.contains("Pda_SyncCommandLog")),
        "{texts:?}"
    );
    assert_eq!(
        out.requests,
        out.wire.len() + 3,
        "BEGIN, the command log read, the verb's statements, ROLLBACK"
    );
}
