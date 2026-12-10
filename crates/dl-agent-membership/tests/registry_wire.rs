//! RT-2055 R3: the recorded-wire diff. Every scenario runs twice against a scripted TDS
//! server, once with `sql_mode: legacy` and once with `registry`; the statements each path
//! sends (text, parameter name, declared type, value, order) must be identical, and so must
//! what the module made of the answers (ok or the error).
//!
//! The registry path wraps each session in its transaction (`BEGIN`, the statements,
//! `COMMIT`/`ROLLBACK`) and the module's own transaction control is left to it; neither is
//! a statement of the module, so the wires compare the statements only. The fake server answers
//! every request with `DONE`, so each statement reads no rows: the scenarios are the module's
//! readers and its writer's lookups, guards and locks, up to the first decision that needs a row.

use std::sync::{Arc, Mutex};

use dl_agent_membership::jobs::plan::PmsWriter;
use dl_agent_membership::smile::{
    AvailabilitySource, FolioSource, OccupancyColumns, RoomSource, SmileHealth, TdsSmile,
};
use dl_agent_membership::sqlreg::{SqlMode, WireCall, WireLog};
use dl_agent_membership::terms::TermsSource;
use dl_agent_membership::writer::folio::{FolioWriter, WriteOptions};
use dl_agent_membership::writer::smile_writer::SmileWriter;
use dl_decimal::Decimal;
use dl_tds::fake::{FakeServer, Script};
use dl_time::{Date, DateTime};

fn day(s: &str) -> Date {
    s.parse().expect("a date")
}

fn at(s: &str) -> DateTime {
    s.parse().expect("a date-time")
}

struct Outcome {
    wire: Vec<WireCall>,
    results: Vec<String>,
}

fn run(mode: SqlMode, f: impl FnOnce(&Arc<TdsSmile>) -> Vec<String>) -> Outcome {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_FO;Encrypt=false;Connect Timeout=5;User ID=u;Password=p",
        srv.addr().port()
    );
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let smile = Arc::new(
        TdsSmile::new(&dsn)
            .expect("a source")
            .with_mode(mode)
            .expect("the mode opens")
            .with_wire_recorder(Arc::clone(&wire)),
    );
    assert_eq!(smile.mode(), mode);
    let results = f(&smile);
    let wire = wire.lock().unwrap().clone();
    Outcome { wire, results }
}

/// Runs the scenario in both modes and checks the wires and the outcomes are equal.
fn same(name: &str, f: impl Fn(&Arc<TdsSmile>) -> Vec<String>) -> Vec<WireCall> {
    let legacy = run(SqlMode::Legacy, &f);
    let registry = run(SqlMode::Registry, &f);
    assert!(!legacy.wire.is_empty(), "{name}: nothing was sent");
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

fn writer(s: &Arc<TdsSmile>) -> SmileWriter {
    SmileWriter::new(Arc::clone(s), FolioWriter::new(WriteOptions::default()))
}

#[test]
fn recorded_wire_legacy_equals_registry() {
    let mut all: Vec<WireCall> = Vec::new();
    let (from, to) = (day("2026-12-01"), day("2026-12-31"));

    all.extend(same("health and the room scan", |s| {
        vec![
            shown(&s.ping()),
            shown(&s.scan_rooms()),
            shown(&s.room_types()),
            shown(&s.probe_occupancy(from, to)),
            shown(&s.scan_occupancy(from, to, 1000)),
            shown(&s.scan_room_blocks(from, to)),
            shown(&s.scan_group_blocks(from, to)),
            shown(&s.extra_bed_usage(from, to, 1000, "EXB")),
        ]
    }));
    all.extend(same("the folio scan", |s| {
        let mut out = vec![shown(&s.occupancy_columns()), shown(&s.earn_catalog("EXB"))];
        out.push(shown(&s.room_charge_trn_since(at("2026-12-01T00:00:00"))));
        for (num_enf, extra_bed) in [(false, true), (true, false)] {
            let cols = OccupancyColumns {
                num_enf,
                extra_bed,
                ..OccupancyColumns::default()
            };
            out.push(shown(&s.changed_folios(
                at("2026-12-01T00:00:00"),
                500,
                cols,
            )));
        }
        let pairs = [dl_agent_membership::folio::earn::EarnPair::of(
            "100",
            Some("1"),
        )];
        out.push(shown(
            &s.revenues(&["1001".to_owned(), "1002".to_owned()], &pairs),
        ));
        let nums = [Decimal::from(1), Decimal::from(2)];
        out.push(shown(&s.guests(&nums, "[TelNumM]")));
        out.push(shown(&s.extra_bed_special_qty(&nums, "EXB", true)));
        out
    }));
    all.extend(same("the terms read", |s| {
        vec![
            shown(&TermsSource::read(s.as_ref(), None, "EXB").map(|r| r.0)),
            shown(&TermsSource::read(s.as_ref(), Some("H1"), "EXB").map(|r| r.0)),
        ]
    }));
    all.extend(same("the writer's lookups and guards", |s| {
        let w = writer(s);
        let nums = [Decimal::from(7)];
        vec![
            shown(&w.lookup_by_confirmation("EXT-1")),
            shown(&w.lookup_by_folio_nums(&nums)),
            shown(&w.has_posted_ref(&nums, "VCH-1")),
            shown(&w.find_travel_agent(5)),
            shown(&w.read_extra_bed_inputs(None, Some("EXB"))),
        ]
    }));
    // A session that takes the cancel lock: the applock call is refused by the empty answer, the
    // module rolls back, and the registry mode rolls back with it.
    all.extend(same("a locked write rolls back", |s| {
        let w = writer(s);
        vec![
            shown(&w.cancel_folio(Decimal::from(7))),
            shown(&w.post_discount(Decimal::from(7), Decimal::from(10), "DSC", "VCH-2")),
        ]
    }));

    assert!(all.len() >= 25, "only {} statements compared", all.len());
}
