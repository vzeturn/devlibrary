//! `fo.ar_search` (RT-1558 S030) on a hand-written source: payload rules, wire result, the
//! `ar_database_invalid` refusal, read-only behaviour and no query, account, name or VAT code in
//! the log; and the text match over TCVN3-stored names. The SQL text is pinned in the crate's
//! unit tests.

mod commands_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::fo_ar::{filter, is_number};
use dl_agent_pda_sync::commands::{
    AR_DATABASE_INVALID, FoArRead, FoArSource, SiteCommandExecutor, reasons, runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::mapping::tcvn3;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, FoArAccount, FoArSearchPayload, FoArSearchResult, SyncCommand,
    SyncCommandResult, site_command_types,
};
use dl_agent_pda_sync::reporting::{Level, Logger, LoggerConfig, MemorySink};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

#[derive(Default)]
struct FakeSource {
    accounts: Vec<FoArAccount>,
    refusal: Option<String>,
    calls: Mutex<Vec<(i32, String, i32)>>,
}

impl FoArSource for FakeSource {
    fn search(
        &self,
        rvc: i32,
        query: &str,
        limit: i32,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoArRead> {
        self.calls
            .lock()
            .unwrap()
            .push((rvc, query.to_owned(), limit));
        Ok(match &self.refusal {
            Some(r) => FoArRead::refused(r),
            None => FoArRead {
                refusal: None,
                accounts: self.accounts.clone(),
            },
        })
    }
}

fn account(no: i64, name: &str, invoice: &str, vat: &str, hold: bool) -> FoArAccount {
    FoArAccount {
        account_no: no,
        name: name.into(),
        invoice_name: invoice.into(),
        vat_code: vat.into(),
        is_company: true,
        balance: Decimal::from(1_250_000i64),
        credit_limit: Decimal::from(5_000_000i64),
        credit_hold: hold,
    }
}

/// A command id with none of the digits the log test looks for.
const ID: Uuid = Uuid::from_u128(0xaaaa_bbbb_cccc_4ddd_8eee_ffff_aaaa_bbbb);

fn command(rvc: i32, query: &str, limit: i32) -> SyncCommand {
    let payload = FoArSearchPayload {
        rvc,
        query: query.into(),
        limit,
    };
    SyncCommand {
        command_id: ID,
        type_: site_command_types::FO_AR_SEARCH.into(),
        aggregate_key: FoArSearchPayload::aggregate_key(rvc, Uuid::new_v4()),
        expected_hash: None,
        payload: stj::parse(&payload.to_json()).unwrap(),
        created_by: "payments:ar_search".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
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
    let mut e = SiteCommandExecutor::new(store.clone(), clock(1_795_680_000), log);
    if let Some(s) = source {
        e = e.with_fo_ar(s);
    }
    e.execute(c, &Ctx::background()).unwrap()
}

#[test]
fn a_search_is_applied_with_the_accounts_and_no_command_log_row() {
    let store = FakeStore::new();
    let source = Arc::new(FakeSource {
        accounts: vec![account(
            70012,
            "ACME Travel",
            "ACME Travel Co",
            "0101234567",
            true,
        )],
        ..Default::default()
    });
    let c = command(4, " acme ", 10);

    let r = execute(&store, Some(source.clone()), &Logger::none(), &c);

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let raw = r.result.as_ref().unwrap().to_string();
    for field in [
        r#""rvc":4"#,
        r#""account_no":70012"#,
        r#""name":"ACME Travel""#,
        r#""invoice_name":"ACME Travel Co""#,
        r#""vat_code":"0101234567""#,
        r#""is_company":true"#,
        r#""balance":1250000"#,
        r#""credit_limit":5000000"#,
        r#""credit_hold":true"#,
    ] {
        assert!(raw.contains(field), "{field} in {raw}");
    }
    let body = FoArSearchResult::from_value(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(body.accounts, source.accounts);
    assert_eq!(*source.calls.lock().unwrap(), [(4, "acme".to_owned(), 10)]);
    assert_eq!(store.runs(), 0);
    assert!(
        !store.logged(c.command_id),
        "a read-only command writes no command-log row"
    );
}

#[test]
fn the_log_carries_the_count_never_the_query_a_name_or_a_number() {
    let (log, sink) = memory_logger();
    let source = Arc::new(FakeSource {
        accounts: vec![account(70012, "ACME Travel", "", "0101234567", false)],
        ..Default::default()
    });

    execute(
        &FakeStore::new(),
        Some(source),
        &log,
        &command(4, "Acme", 10),
    );

    let lines: Vec<String> = sink.events().iter().map(|e| e.render_message()).collect();
    let counted: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("A/R account(s)"))
        .collect();
    assert_eq!(counted.len(), 1, "{lines:?}");
    assert!(counted[0].contains("1 A/R account(s)"), "{lines:?}");
    assert!(
        !lines.iter().any(|l| l.contains("Acme")
            || l.contains("ACME")
            || l.contains("70012")
            || l.contains("0101234567")),
        "{lines:?}"
    );
}

#[test]
fn an_invalid_payload_is_rejected_without_reading() {
    for (rvc, query, limit) in [
        (0, "acme", 10),
        (4, " ", 10),
        (4, "12345678901234567890123456789012345678901", 10),
        (4, "acme", 0),
        (4, "acme", 21),
    ] {
        let source = Arc::new(FakeSource::default());
        let r = execute(
            &FakeStore::new(),
            Some(source.clone()),
            &Logger::none(),
            &command(rvc, query, limit),
        );
        assert_eq!(r.status, CommandStatus::Rejected, "{query:?}");
        assert!(
            r.reason
                .as_deref()
                .unwrap()
                .starts_with(reasons::INVALID_PAYLOAD),
            "{:?}",
            r.reason
        );
        assert!(source.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn an_unusable_ar_database_is_rejected_with_its_own_reason() {
    let source = Arc::new(FakeSource {
        refusal: Some(AR_DATABASE_INVALID.into()),
        ..Default::default()
    });
    let r = execute(
        &FakeStore::new(),
        Some(source),
        &Logger::none(),
        &command(4, "70012", 10),
    );
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some("ar_database_invalid"));
}

#[test]
fn an_agent_without_the_source_rejects_the_type_and_the_read_is_not_an_order_verb() {
    let r = execute(
        &FakeStore::new(),
        None,
        &Logger::none(),
        &command(4, "70012", 10),
    );
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
    // RT-1751: advertised so the cloud queues it, but still not an order verb.
    assert!(runnable_order_types().iter().any(|t| t == "fo.ar_search"));
    assert!(!dl_agent_pda_sync::commands::is_order_verb("fo.ar_search"));
}

// Names come out of the AR database as TCVN3 bytes; staff type Unicode with or without accents.

fn tcvn3_bytes() -> HashMap<char, u8> {
    let mut map = HashMap::new();
    for b in 0..=255u8 {
        let text = tcvn3::decode(&[b]);
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            map.entry(c).or_insert(b);
        }
    }
    map
}

fn stored(text: &str) -> String {
    let map = tcvn3_bytes();
    let bytes: Vec<u8> = text.chars().map(|c| map[&c]).collect();
    tcvn3::decode(&bytes)
}

fn ledger() -> Vec<FoArAccount> {
    vec![
        account(
            70001,
            &stored("Công ty Du lịch Biển Xanh"),
            "",
            "0301111111",
            false,
        ),
        account(
            70002,
            "ACME Travel",
            &stored("Công ty TNHH Acme"),
            "0102222222-001",
            false,
        ),
        account(70003, &stored("Khách sạn Hoàng Anh"), "", "", true),
    ]
}

fn numbers(accounts: &[FoArAccount]) -> Vec<i64> {
    accounts.iter().map(|a| a.account_no).collect()
}

#[test]
fn an_accented_or_plain_query_finds_a_tcvn3_stored_name_or_invoice_name() {
    for query in ["Công ty", "cong ty", "CONG TY"] {
        assert_eq!(
            numbers(&filter(&ledger(), query, 20)),
            [70001, 70002],
            "{query}"
        );
    }
    assert_eq!(numbers(&filter(&ledger(), "biển xanh", 20)), [70001]);
    assert_eq!(numbers(&filter(&ledger(), "tnhh", 20)), [70002]);
    let held = filter(&ledger(), "hoang anh", 20);
    assert_eq!(numbers(&held), [70003]);
    assert!(held[0].credit_hold, "a held account is listed, flagged");
}

#[test]
fn an_exact_vat_code_ranks_first_then_word_starts_then_contains_and_the_limit_holds() {
    assert_eq!(numbers(&filter(&ledger(), "0102222222-001", 20)), [70002]);
    assert_eq!(numbers(&filter(&ledger(), "2222-001", 20)), [70002]);
    assert_eq!(numbers(&filter(&ledger(), "an", 20)), [70003, 70001]);
    assert_eq!(numbers(&filter(&ledger(), "cong ty", 1)), [70001]);
    assert!(filter(&ledger(), "xyz", 20).is_empty());
}

#[test]
fn only_digits_go_to_the_exact_sql() {
    assert!(is_number("70012"));
    assert!(!is_number("0102222222-001"));
    assert!(!is_number("acme"));
    assert!(!is_number(""));
}
