//! `pos.po_number_read` (RT-1501) on a hand-written source: the agent answers each
//! `tmpInvoice.PONumber` masked (room kept, guest hidden), never puts the raw text in its
//! result or its log, writes no command-log row, cuts at the limit and says `truncated`, and
//! refuses a bad payload before reading. The SQL text is pinned in the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{
    PoNumberRead, PoNumberReadSource, PoNumberRow, SiteCommandExecutor, reasons,
    runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, PosPoNumberReadPayload, PosPoNumberReadResult, SyncCommand, SyncCommandResult,
    site_command_types, table_command_reasons,
};
use dl_agent_pda_sync::reporting::{Level, Logger, LoggerConfig, MemorySink};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

const GUEST: &str = "Nguyen Van An";

struct FakeSource {
    read: PoNumberRead,
    asked: Mutex<Vec<(Option<i64>, i32)>>,
}

impl FakeSource {
    fn new(read: PoNumberRead) -> Arc<FakeSource> {
        Arc::new(FakeSource {
            read,
            asked: Mutex::new(Vec::new()),
        })
    }
}

impl PoNumberReadSource for FakeSource {
    fn read(
        &self,
        check_no: Option<i64>,
        take: i32,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<PoNumberRead> {
        self.asked.lock().unwrap().push((check_no, take));
        let mut read = self.read.clone();
        read.rows
            .truncate(usize::try_from(take).unwrap_or_default());
        Ok(read)
    }
}

fn row(check_no: i64, po_number: &str) -> PoNumberRow {
    PoNumberRow {
        rvc_no: 4,
        check_no,
        po_number: po_number.to_owned(),
    }
}

fn rows(n: i64) -> PoNumberRead {
    PoNumberRead {
        refusal: None,
        rows: (0..n)
            .map(|i| row(400000101 + i, &format!("101-{GUEST}")))
            .collect(),
    }
}

fn command(payload: &str) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: site_command_types::POS_PO_NUMBER_READ.into(),
        aggregate_key: PosPoNumberReadPayload::AGGREGATE.into(),
        expected_hash: None,
        payload: stj::parse(payload).unwrap(),
        created_by: "platform".into(),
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
    let mut e = SiteCommandExecutor::new(store.clone(), clock(1_795_766_400), log);
    if let Some(s) = source {
        e = e.with_po_number_reads(s);
    }
    e.execute(c, &Ctx::background()).unwrap()
}

fn messages(sink: &MemorySink) -> String {
    sink.events()
        .iter()
        .map(|e| e.render_message())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn po_number_read_answers_masked_rows_and_never_the_raw_text() {
    let store = FakeStore::new();
    let source = FakeSource::new(PoNumberRead {
        refusal: None,
        rows: vec![row(400000101, &format!("101-{GUEST}")), row(400000102, "")],
    });
    let (log, sink) = memory_logger();
    let c = command(r#"{"check_no":400000101,"limit":5,"reason":"acceptance"}"#);

    let r = execute(&store, Some(source.clone()), &log, &c);

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(*source.asked.lock().unwrap(), [(Some(400000101), 6)]);
    let raw = r.result.as_ref().unwrap();
    let body = PosPoNumberReadResult::from_value(raw).unwrap();
    assert_eq!(body.rows.len(), 2);
    assert_eq!(
        body.rows[0].po_number_masked,
        format!("101-N{}", "*".repeat(12))
    );
    assert_eq!((body.rows[0].length, body.rows[0].empty), (17, false));
    assert_eq!(
        (body.rows[1].po_number_masked.as_str(), body.rows[1].empty),
        ("", true)
    );
    assert!(!body.truncated);
    let json = body.to_json();
    assert!(
        !json.contains("Nguyen") && !json.contains("Van An"),
        "{json}"
    );
    let logged = messages(&sink);
    assert!(logged.contains("2 masked row(s)"), "{logged}");
    assert!(
        !logged.contains("Nguyen") && !logged.contains('*'),
        "{logged}"
    );
    assert_eq!(store.runs(), 0);
    assert!(
        !store.logged(c.command_id),
        "a read-only command writes no command-log row"
    );
}

#[test]
fn po_number_read_cuts_at_the_limit_and_says_truncated() {
    let store = FakeStore::new();
    let source = FakeSource::new(rows(30));

    let r = execute(
        &store,
        Some(source.clone()),
        &Logger::none(),
        &command("{}"),
    );

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(*source.asked.lock().unwrap(), [(None, 21)]);
    let body = PosPoNumberReadResult::from_value(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(body.rows.len(), 20);
    assert!(body.truncated);

    let exact = FakeSource::new(rows(3));
    let r = execute(
        &store,
        Some(exact),
        &Logger::none(),
        &command(r#"{"limit":3}"#),
    );
    let body = PosPoNumberReadResult::from_value(r.result.as_ref().unwrap()).unwrap();
    assert_eq!((body.rows.len(), body.truncated), (3, false));
}

#[test]
fn po_number_read_refuses_a_bad_payload_before_reading() {
    let store = FakeStore::new();
    for payload in [
        r#"{"check_no":0}"#,
        r#"{"limit":0}"#,
        r#"{"limit":51}"#,
        "[]",
    ] {
        let source = FakeSource::new(rows(1));
        let r = execute(
            &store,
            Some(source.clone()),
            &Logger::none(),
            &command(payload),
        );
        assert_eq!(r.status, CommandStatus::Rejected, "{payload}");
        assert!(
            r.reason
                .as_deref()
                .unwrap()
                .starts_with(reasons::INVALID_PAYLOAD),
            "{payload}: {:?}",
            r.reason
        );
        assert!(source.asked.lock().unwrap().is_empty(), "{payload}");
    }
}

#[test]
fn po_number_read_passes_a_refusal_on_and_is_unknown_without_a_source() {
    let store = FakeStore::new();
    let refused = FakeSource::new(PoNumberRead::refused(
        table_command_reasons::SCHEMA_UNSUPPORTED,
    ));
    let r = execute(&store, Some(refused), &Logger::none(), &command("{}"));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some("schema_unsupported"));

    let r = execute(&store, None, &Logger::none(), &command("{}"));
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
    assert_eq!(store.runs(), 0);
}

#[test]
fn po_number_read_is_advertised_but_is_not_an_order_verb() {
    let advertised = runnable_order_types();
    assert!(advertised.iter().any(|v| v == "pos.po_number_read"));
    assert!(!dl_agent_pda_sync::commands::is_order_verb(
        "pos.po_number_read"
    ));
}
