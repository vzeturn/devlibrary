//! `fo.hotel_date` (RT-1610 S102) on a hand-written source: payload rules, the wire result, a
//! missing Front Office as a reason in an Applied result, read-only behaviour, the heartbeat
//! advert. The SQL text is pinned in the crate's unit tests.

mod commands_support;

use std::sync::{Arc, Mutex};

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{
    FoHotelDateRead, FoHotelDateSource, SiteCommandExecutor, reasons, runnable_order_types,
};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, FoHotelDatePayload, FoHotelDateResult, SyncCommand, SyncCommandResult,
    fo_hotel_date_reasons, site_command_types,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

#[derive(Default)]
struct FakeSource {
    read: FoHotelDateRead,
    fail: bool,
    calls: Mutex<Vec<i32>>,
}

impl FoHotelDateSource for FakeSource {
    fn read(&self, rvc: i32, _ctx: &Ctx) -> dl_agent_pda_sync::commands::Result<FoHotelDateRead> {
        self.calls.lock().unwrap().push(rvc);
        if self.fail {
            return Err(dl_agent_pda_sync::commands::CommandError::invalid(
                "store down",
            ));
        }
        Ok(self.read.clone())
    }
}

fn command(rvc: i32) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: site_command_types::FO_HOTEL_DATE.into(),
        aggregate_key: FoHotelDatePayload::aggregate_key(rvc, Uuid::new_v4()),
        expected_hash: None,
        payload: stj::parse(&FoHotelDatePayload { rvc }.to_json()).unwrap(),
        created_by: "shift:fo_date".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn execute(
    store: &Arc<FakeStore>,
    source: Option<Arc<FakeSource>>,
    c: &SyncCommand,
) -> dl_agent_pda_sync::commands::Result<SyncCommandResult> {
    let log = Logger::none();
    let mut e = SiteCommandExecutor::new(store.clone(), clock(1_795_680_000), &log);
    if let Some(s) = source {
        e = e.with_fo_hotel_date(s);
    }
    e.execute(c, &Ctx::background())
}

fn read(pos: Option<&str>, fo: Option<&str>, reason: Option<&str>) -> FoHotelDateRead {
    FoHotelDateRead {
        pos_date: pos.map(str::to_owned),
        hotel_date: fo.map(str::to_owned),
        reason: reason.map(str::to_owned),
    }
}

#[test]
fn both_dates_are_applied_with_no_command_log_row() {
    let store = FakeStore::new();
    let source = Arc::new(FakeSource {
        read: read(Some("2026-11-29"), Some("2026-11-28"), None),
        ..Default::default()
    });
    let c = command(4);

    let r = execute(&store, Some(source.clone()), &c).unwrap();

    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(
        r.result.as_ref().unwrap().to_string(),
        r#"{"rvc":4,"pos_date":"2026-11-29","hotel_date":"2026-11-28"}"#
    );
    assert_eq!(*source.calls.lock().unwrap(), [4]);
    assert_eq!(store.runs(), 0);
    assert!(
        !store.logged(c.command_id),
        "a read writes no command-log row"
    );
}

#[test]
fn a_missing_front_office_is_a_reason_in_an_applied_result() {
    for why in [
        fo_hotel_date_reasons::INTERFACE_OFF,
        fo_hotel_date_reasons::DATABASE_INVALID,
        fo_hotel_date_reasons::HOTEL_DATE_MISSING,
    ] {
        let source = Arc::new(FakeSource {
            read: read(Some("2026-11-29"), None, Some(why)),
            ..Default::default()
        });
        let r = execute(&FakeStore::new(), Some(source), &command(4)).unwrap();
        assert_eq!(r.status, CommandStatus::Applied, "{why}");
        let body = FoHotelDateResult::from_value(r.result.as_ref().unwrap()).unwrap();
        assert_eq!(body.hotel_date, None);
        assert_eq!(body.reason.as_deref(), Some(why));
        assert_eq!(body.pos_date.as_deref(), Some("2026-11-29"));
    }
}

#[test]
fn a_bad_payload_is_rejected_and_nothing_is_read() {
    let source = Arc::new(FakeSource::default());
    let r = execute(&FakeStore::new(), Some(source.clone()), &command(0)).unwrap();
    assert_eq!(r.status, CommandStatus::Rejected);
    assert!(source.calls.lock().unwrap().is_empty());
}

#[test]
fn a_store_error_propagates_to_the_channel() {
    let source = Arc::new(FakeSource {
        fail: true,
        ..Default::default()
    });
    assert!(execute(&FakeStore::new(), Some(source), &command(4)).is_err());
}

#[test]
fn an_agent_without_the_source_rejects_the_type_and_the_read_is_advertised() {
    let r = execute(&FakeStore::new(), None, &command(4)).unwrap();
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reasons::UNKNOWN_TYPE));
    assert!(runnable_order_types().iter().any(|t| t == "fo.hotel_date"));
}

#[test]
fn the_ar_and_picture_reads_are_advertised() {
    let advertised = runnable_order_types();
    for verb in ["fo.ar_search", "fo.guest_picture"] {
        assert!(
            advertised.iter().any(|t| t == verb),
            "{verb} is not advertised"
        );
    }
}
