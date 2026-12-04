//! RT-2055 R3: every statement the readers build is a registered one. The readers of the
//! module run against a source that sends nothing: each statement is resolved against the op
//! registry (its registered text, or the registered template with its holes filled, and
//! parameters with the registered names and types) and every answer is empty. A statement the
//! registry would refuse in `sql_mode: registry` shows up here as `refused: ...` on the wire log.

use std::sync::{Arc, Mutex};

use dl_agent_membership::checkout::sql::{
    scan_cancelled, scan_checked_out, scan_walk_ins, scan_walk_ins_page,
};
use dl_agent_membership::earn::sql::{FolioScope, room_charge_trn};
use dl_agent_membership::folio::earn::EarnPair;
use dl_agent_membership::identity::IdentityProbe;
use dl_agent_membership::smile::{
    AvailabilitySource, FolioSource, OccupancyColumns, RoomSource, SmileHealth, TdsSmile,
};
use dl_agent_membership::sqlreg::{Db, WireCall, WireLog};
use dl_agent_membership::terms::TermsSource;
use dl_decimal::Decimal;
use dl_time::{Date, DateTime};

const DSN: &str = "Server=127.0.0.1,1;Database=SMILE_FO;User ID=u;Password=p;Encrypt=false";

fn day(s: &str) -> Date {
    s.parse().expect("a date")
}

fn at(s: &str) -> DateTime {
    s.parse().expect("a date-time")
}

fn refused(wire: &WireLog) -> Vec<String> {
    wire.lock()
        .unwrap()
        .iter()
        .filter(|w| w.text.starts_with("refused: "))
        .map(|w| w.text.clone())
        .collect()
}

/// The statement texts the readers sent, once each.
fn distinct(wire: &WireLog) -> usize {
    let mut seen: Vec<String> = Vec::new();
    for WireCall { text, .. } in wire.lock().unwrap().iter() {
        if !seen.contains(text) {
            seen.push(text.clone());
        }
    }
    seen.len()
}

#[test]
fn every_statement_the_source_readers_build_is_registered() {
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let s = TdsSmile::for_check(DSN)
        .unwrap()
        .with_wire_recorder(Arc::clone(&wire));
    let (from, to) = (day("2026-12-01"), day("2026-12-31"));

    // The identity probe and the health ping.
    let _ = s.ping();
    let _ = s.read_identity();
    // The folio scan: every optional-column combination, both list shapes.
    let _ = s.occupancy_columns();
    let _ = s.earn_catalog("EXB");
    let _ = s.room_charge_trn_since(at("2026-12-01T00:00:00"));
    for (num_enf, extra_bed) in [(false, false), (false, true), (true, false), (true, true)] {
        let cols = OccupancyColumns {
            num_enf,
            extra_bed,
            ..OccupancyColumns::default()
        };
        let _ = s.changed_folios(at("2026-12-01T00:00:00"), 500, cols);
    }
    let pair_sets = [
        vec![EarnPair::any_sub("100")],
        vec![EarnPair::of("100", Some("1"))],
        vec![
            EarnPair::any_sub("100"),
            EarnPair::of("200", Some("2")),
            EarnPair::of("300", None),
        ],
    ];
    for pairs in &pair_sets {
        let _ = s.revenues(&["1001".to_owned()], pairs);
        let _ = s.revenues(&["1001".to_owned(), "1002".to_owned()], pairs);
    }
    let nums = [Decimal::from(1), Decimal::from(2)];
    let _ = s.guests(&nums[..1], "[TelNumM]");
    let _ = s.guests(&nums, "[TelNumM]");
    for cancel in [false, true] {
        let _ = s.extra_bed_special_qty(&nums, "EXB", cancel);
    }
    // The occupancy scan.
    let _ = s.scan_rooms();
    let _ = s.room_types();
    let _ = s.probe_occupancy(from, to);
    let _ = s.scan_occupancy(from, to, 1000);
    let _ = s.scan_room_blocks(from, to);
    let _ = s.scan_group_blocks(from, to);
    let _ = s.extra_bed_usage(from, to, 1000, "EXB");
    // The terms read.
    let _ = TermsSource::read(&s, None, "EXB");
    let _ = TermsSource::read(&s, Some("H1"), "EXB");

    let bad = refused(&wire);
    assert!(bad.is_empty(), "the registry refuses: {bad:#?}");
    assert!(
        distinct(&wire) >= 25,
        "only {} statements ran",
        distinct(&wire)
    );
}

#[test]
fn every_statement_the_check_out_scans_build_is_registered() {
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let mut db = Db::check(Some(&wire));
    let codes = ["B1".to_owned(), "B2".to_owned()];
    let _ = scan_checked_out(&mut db, &codes[..1]);
    let _ = scan_checked_out(&mut db, &codes);
    let _ = scan_cancelled(&mut db, &codes);
    let since = dl_time::OffsetDateTime::parse_rfc3339("2026-12-01T00:00:00+07:00").unwrap();
    let many: Vec<Decimal> = (1..=17).map(Decimal::from).collect();
    for exclude in [&[][..], &many[..1], &many[..]] {
        let _ = scan_walk_ins(&mut db, "[TelNumM]", since, exclude, 100);
    }
    for cursor in [
        None,
        Some(dl_agent_membership::checkout::sql::WalkInCursor {
            checked_out_at: at("2026-12-02T00:00:00"),
            confirm_num: Decimal::from(5),
        }),
    ] {
        let _ = scan_walk_ins_page(
            &mut db,
            "[TelNumM]",
            at("2026-12-01T00:00:00"),
            at("2026-12-04T00:00:00"),
            cursor,
            100,
        );
    }
    let scopes = [
        FolioScope::Bookings(vec!["B1".into(), "B2".into()]),
        FolioScope::WalkIns(vec![Decimal::from(1), Decimal::from(2)]),
    ];
    for scope in &scopes {
        let _ = room_charge_trn(&mut db, scope);
    }
    let bad = refused(&wire);
    assert!(bad.is_empty(), "the registry refuses: {bad:#?}");
    assert!(
        distinct(&wire) >= 5,
        "only {} statements ran",
        distinct(&wire)
    );
}
