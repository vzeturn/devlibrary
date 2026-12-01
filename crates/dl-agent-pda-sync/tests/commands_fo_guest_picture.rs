//! `fo.guest_picture` (RT-1558 S032, ADR 0207) on a hand-written source: payload rules, the
//! wire result (a picture as base64 with its sniffed type, or a reason), the size cap, a refusal,
//! read-only behaviour and no room, folio number or picture byte in the log. The SQL text is
//! pinned in the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::fo_guest_picture::content_type;
use dl_agent_pda_sync::commands::{FoPictureRead, FoPictureSource, SiteCommandExecutor, reasons};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, FoGuestPicturePayload, FoGuestPictureResult, SyncCommand, SyncCommandResult,
    fo_guest_picture_reasons as why, site_command_types, txn_reasons::FOLIO_DATABASE_INVALID,
};
use dl_agent_pda_sync::reporting::{Level, Logger, LoggerConfig, MemorySink};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_encoding::base64::STANDARD;
use dl_uuid::Uuid;

/// The 8-byte PNG signature and a few bytes of body.
const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];

struct FakeSource {
    read: FoPictureRead,
    calls: Mutex<Vec<(i32, String, i64)>>,
}

impl FakeSource {
    fn answering(read: FoPictureRead) -> Arc<FakeSource> {
        Arc::new(FakeSource {
            read,
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl FoPictureSource for FakeSource {
    fn picture(
        &self,
        rvc: i32,
        room_no: &str,
        folio_num: i64,
        _ctx: &Ctx,
    ) -> dl_agent_pda_sync::commands::Result<FoPictureRead> {
        self.calls
            .lock()
            .unwrap()
            .push((rvc, room_no.to_owned(), folio_num));
        Ok(self.read.clone())
    }
}

/// A command id with none of the digits the log test looks for.
const ID: Uuid = Uuid::from_u128(0xaaaa_bbbb_cccc_4ddd_8eee_ffff_aaaa_bbbb);

fn command(rvc: i32, room: &str, folio: i64) -> SyncCommand {
    let payload = FoGuestPicturePayload {
        rvc,
        room_no: room.into(),
        folio_num: folio,
    };
    SyncCommand {
        command_id: ID,
        type_: site_command_types::FO_GUEST_PICTURE.into(),
        aggregate_key: FoGuestPicturePayload::aggregate_key(rvc, Uuid::new_v4()),
        expected_hash: None,
        payload: stj::parse(&payload.to_json()).unwrap(),
        created_by: "payment:room_picture".into(),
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
        e = e.with_fo_picture(s);
    }
    e.execute(c, &Ctx::background()).unwrap()
}

fn body(r: &SyncCommandResult) -> FoGuestPictureResult {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    FoGuestPictureResult::from_value(r.result.as_ref().unwrap()).unwrap()
}

#[test]
fn an_avatar_is_answered_as_base64_with_its_type_and_no_command_log_row() {
    let store = FakeStore::new();
    let source = FakeSource::answering(FoPictureRead::Found(PNG.to_vec()));
    let c = command(4, " 101 ", 50012);

    let r = execute(&store, Some(source.clone()), &Logger::none(), &c);

    let b = body(&r);
    assert_eq!((b.rvc, b.folio_num), (4, 50012));
    assert_eq!(b.content_type.as_deref(), Some("image/png"));
    assert_eq!(STANDARD.decode(b.base64.unwrap().as_bytes()).unwrap(), PNG);
    assert_eq!(b.reason, None);
    assert_eq!(
        *source.calls.lock().unwrap(),
        [(4, "101".to_owned(), 50012)]
    );
    assert_eq!(store.runs(), 0);
    assert!(
        !store.logged(c.command_id),
        "a read-only command writes no command-log row"
    );
}

#[test]
fn no_picture_is_applied_with_the_reason_and_no_bytes() {
    for (read, reason) in [
        (FoPictureRead::Missing(why::NONE), why::NONE),
        (
            FoPictureRead::Missing(why::FOLIO_NOT_IN_HOUSE),
            why::FOLIO_NOT_IN_HOUSE,
        ),
        (FoPictureRead::Missing(why::UNAVAILABLE), why::UNAVAILABLE),
        (FoPictureRead::Found(Vec::new()), why::NONE),
        (
            FoPictureRead::Found(b"%PDF-1.7 scan".to_vec()),
            why::FORMAT_UNKNOWN,
        ),
        (
            FoPictureRead::Found({
                let mut big = vec![0xFF, 0xD8, 0xFF];
                big.resize(FoGuestPicturePayload::MAX_BYTES + 1, 0);
                big
            }),
            why::TOO_LARGE,
        ),
    ] {
        let r = execute(
            &FakeStore::new(),
            Some(FakeSource::answering(read)),
            &Logger::none(),
            &command(4, "101", 50012),
        );
        let b = body(&r);
        assert_eq!(b.reason.as_deref(), Some(reason));
        assert_eq!((b.base64, b.content_type), (None, None), "{reason}");
    }
}

#[test]
fn a_picture_at_the_cap_is_still_answered() {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF];
    jpeg.resize(FoGuestPicturePayload::MAX_BYTES, 0);
    let r = execute(
        &FakeStore::new(),
        Some(FakeSource::answering(FoPictureRead::Found(jpeg))),
        &Logger::none(),
        &command(4, "101", 50012),
    );
    assert_eq!(body(&r).content_type.as_deref(), Some("image/jpeg"));
}

#[test]
fn the_log_carries_the_outcome_never_the_room_the_folio_or_a_byte() {
    let (log, sink) = memory_logger();
    let source = FakeSource::answering(FoPictureRead::Found(PNG.to_vec()));

    execute(
        &FakeStore::new(),
        Some(source),
        &log,
        &command(4, "707", 98765),
    );

    let lines: Vec<String> = sink.events().iter().map(|e| e.render_message()).collect();
    assert!(lines.iter().any(|l| l.contains("found")), "{lines:?}");
    let encoded = STANDARD.encode(PNG);
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("707") || l.contains("98765") || l.contains(&encoded)),
        "{lines:?}"
    );
}

#[test]
fn an_unusable_front_office_database_is_rejected_with_the_room_charge_reason() {
    let source = FakeSource::answering(FoPictureRead::Refused(FOLIO_DATABASE_INVALID.into()));
    let r = execute(
        &FakeStore::new(),
        Some(source),
        &Logger::none(),
        &command(4, "101", 50012),
    );
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some("txn_folio_database_invalid"));
}

#[test]
fn an_invalid_payload_is_rejected_without_reading() {
    for (rvc, room, folio) in [
        (0, "101", 1),
        (4, " ", 1),
        (4, &"1".repeat(21) as &str, 1),
        (4, "101", 0),
    ] {
        let source = FakeSource::answering(FoPictureRead::Found(PNG.to_vec()));
        let r = execute(
            &FakeStore::new(),
            Some(source.clone()),
            &Logger::none(),
            &command(rvc, room, folio),
        );
        assert_eq!(r.status, CommandStatus::Rejected, "{room:?}");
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
fn an_agent_without_the_source_rejects_the_type() {
    let r = execute(
        &FakeStore::new(),
        None,
        &Logger::none(),
        &command(4, "101", 50012),
    );
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
}

#[test]
fn the_type_is_sniffed_from_the_first_bytes() {
    assert_eq!(content_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
    assert_eq!(content_type(&PNG), Some("image/png"));
    assert_eq!(content_type(b"GIF89a...."), Some("image/gif"));
    assert_eq!(content_type(b"GIF87a...."), Some("image/gif"));
    assert_eq!(content_type(b"BM0123456789abcd"), Some("image/bmp"));
    assert_eq!(content_type(b"BM"), None);
    assert_eq!(content_type(b"<svg onload=x>"), None);
    assert_eq!(content_type(&[]), None);
}
