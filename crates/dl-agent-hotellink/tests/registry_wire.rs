//! RT-2055 R4: the recorded-wire diff. Every scenario runs twice against a scripted TDS server,
//! once with `sql_mode: legacy` and once with `registry`; the statements each path sends (text,
//! parameter name, declared type, value, order) must be identical, and so must what the repository
//! made of the answers (ok or the error).
//!
//! The registry path wraps each repository call in its transaction (`BEGIN`, the statements,
//! `COMMIT`/`ROLLBACK`) and the module's own transaction control is left to it; neither is a statement
//! of the module, so the wires compare the statements only. The fake server answers every request
//! with `DONE`, so each statement reads no rows: the scenarios are the repository's readers and the
//! writes that do not need a row to go on.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dl_agent::sql::{Pool, PoolOptions, TdsConnector};
use dl_agent_hotellink::jobmodel::MappingRow;
use dl_agent_hotellink::pms::{
    AdditionalName, AuditQuery, Folio, FolioRate, FullRepo, PmsRepo, SqlRepo, Val,
};
use dl_agent_hotellink::sqlreg::{SqlMode, WireCall, WireLog};
use dl_tds::fake::{FakeServer, Script};
use dl_time::{Date, DateTime};

struct Outcome {
    wire: Vec<WireCall>,
    results: Vec<String>,
}

fn run(mode: SqlMode, f: impl FnOnce(&SqlRepo) -> Vec<String>) -> Outcome {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_FO;Encrypt=false;Connect Timeout=5;User ID=u;Password=p",
        srv.addr().port()
    );
    let pool = Arc::new(Pool::new(
        "hl-wire-test",
        TdsConnector::parse(&dsn).expect("a connection string"),
        PoolOptions::default(),
    ));
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let repo = SqlRepo::new(pool)
        .with_mode(mode)
        .expect("the mode opens")
        .with_wire_recorder(Arc::clone(&wire));
    assert_eq!(repo.mode(), mode);
    let results = f(&repo);
    let wire = wire.lock().unwrap().clone();
    Outcome { wire, results }
}

/// Runs the scenario in both modes and checks the wires and the outcomes are equal.
fn same(name: &str, f: impl Fn(&SqlRepo) -> Vec<String>) -> Vec<WireCall> {
    let legacy = run(SqlMode::Legacy, &f);
    let registry = run(SqlMode::Registry, &f);
    assert!(!legacy.wire.is_empty(), "{name}: nothing was sent");
    assert!(
        legacy.wire.iter().all(|w| !w.text.starts_with("refused")),
        "{name}: a statement was refused"
    );
    assert_eq!(legacy.results, registry.results, "{name}: outcomes differ");
    assert_eq!(
        legacy.wire.len(),
        registry.wire.len(),
        "{name}: statement count differs"
    );
    for (i, (l, r)) in legacy.wire.iter().zip(&registry.wire).enumerate() {
        assert_eq!(l, r, "{name}: statement {i} differs");
    }
    legacy.wire
}

fn shown<T: std::fmt::Debug, E: std::fmt::Debug>(r: &Result<T, E>) -> String {
    format!("{r:?}")
}

fn at(s: &str) -> DateTime {
    s.parse().expect("a date-time")
}

fn day(s: &str) -> Date {
    s.parse().expect("a date")
}

fn folio() -> Folio {
    Folio {
        id: 7,
        folio_num: 1001.0,
        arrival_date: at("2026-12-01T14:00:00"),
        departure_date: at("2026-12-03T12:00:00"),
        room_type_code: "DLX".into(),
        last_name: "NGUYEN".into(),
        ..Folio::default()
    }
}

fn rate(n: &str) -> FolioRate {
    FolioRate {
        folio_num: 1001.0,
        h_date: at(&format!("{n}T00:00:00")),
        to_date: at(&format!("{n}T23:59:00")),
        rate_amount: 1_500_000.0,
        ..FolioRate::default()
    }
}

fn mapping(code: &str) -> MappingRow {
    MappingRow {
        room_id: "R1".into(),
        room_type_code: code.into(),
        split_part: Some(1),
        total_part: Some(2),
        is_booking: false,
    }
}

#[test]
fn recorded_wire_legacy_equals_registry() {
    let mut all: Vec<WireCall> = Vec::new();

    all.extend(same("the booking lookups", |r| {
        vec![
            shown(&r.get_folios("EXT-1")),
            shown(&r.get_folios_by_booker("B-1")),
            shown(&r.get_folios_by_booker("  ")),
            shown(&r.has_user_cancelled_folio("B-1", "I-1")),
            shown(&r.has_user_cancelled_folio("B-1", "B-1")),
            shown(&r.agent_cancelled_folio_nums("B-1", "I-1")),
            shown(&r.get_folio_rates(1001.0)),
        ]
    }));
    all.extend(same("the hotel reads", |r| {
        vec![
            shown(&r.get_global_param_int("HLAGENT_X")),
            shown(&r.get_client_by_name("ACME")),
            shown(&r.get_client_by_folio_num(55.0)),
            shown(&r.get_client_contact_by_name("A. Nguyen")),
            shown(&r.get_client_sts(55.0)),
            shown(&r.get_hotel_date()),
            shown(&r.test_connection()),
            shown(&r.get_room_type_mapped()),
            shown(&r.get_availability(day("2026-12-01"), 30)),
        ]
    }));
    all.extend(same("the audit", |r| {
        let window = AuditQuery {
            from: at("2026-12-01T00:00:00"),
            max_rows: 50,
            log_rows: 5,
            keys: Vec::new(),
        };
        let keyed = AuditQuery {
            keys: vec!["K1".into(), "K2".into()],
            ..window.clone()
        };
        vec![
            shown(&r.audit_folios(&window)),
            shown(&r.audit_folios(&keyed)),
        ]
    }));
    all.extend(same("the numbers SMILE hands out", |r| {
        vec![
            shown(&r.get_new_confirm_num()),
            shown(&r.get_next_folio_num()),
        ]
    }));
    all.extend(same("a booking is written", |r| {
        let rates = [rate("2026-12-01"), rate("2026-12-02")];
        let an = AdditionalName {
            folio_num: 1001.0,
            last_name: "NGUYEN".into(),
            ..AdditionalName::default()
        };
        vec![shown(&r.insert_folio_with_rates(&folio(), &rates, &an))]
    }));
    all.extend(same("a booking is changed", |r| {
        let mut set: BTreeMap<&'static str, Val> = BTreeMap::new();
        set.insert("ArrivalDate", Val::Time(at("2026-12-02T14:00:00")));
        set.insert("LastName", Val::Str("TRAN".into()));
        set.insert("RateAmount", Val::F64(1_600_000.0));
        set.insert("IncludeBF", Val::Bool(true));
        set.insert("NumAdult", Val::I32(2));
        vec![
            shown(&r.update_folio_fields(1001.0, &set)),
            shown(&r.replace_folio_rates(1001.0, &[rate("2026-12-02")])),
            shown(&r.update_additional_name(
                1001.0,
                "TRAN",
                "t@x.y",
                at("2026-12-02T14:00:00"),
                at("2026-12-04T12:00:00"),
            )),
            shown(&r.stamp_folio_change(1001.0)),
            shown(&r.append_folio_log(1001.0, "HL:Update", "old", "new")),
            shown(&r.append_folio_log_any(1001.0, "HL:Cancel", "", "cancelled")),
            shown(&r.seed_global_param_if_absent("HLAGENT_X", "1")),
        ]
    }));
    // The cancel and the mapping writes stop at the first answer that needs a row (the cancel
    // number, a count); the statements before it are compared, and the samples test of the crate
    // resolves every other one.
    all.extend(same("a cancel and the mapping writes", |r| {
        vec![
            shown(&r.cancel_folios(&[folio()])),
            shown(&r.ensure_room_type_mapped()),
            shown(&r.insert_mapping(&mapping("DLX"))),
            shown(&r.update_mapping(&mapping("DLX"), &mapping("STD"))),
            shown(&r.delete_mapping(&mapping("DLX"))),
        ]
    }));

    eprintln!("{} statements compared", all.len());
    assert!(all.len() >= 30, "only {} statements compared", all.len());
}
