use dl_tds::Param;
use dl_time::DateTime;

use super::*;
use crate::pms::sql::*;

#[test]
fn every_statement_is_valid_and_has_a_unique_key() {
    let reg = statements();
    assert_eq!(reg.len(), 44, "{} statements", reg.len());
    assert_eq!(resolver().ids().len(), 43);
}

/// Every text a pinned builder produces (the matrix of `sql_variants`) is the registered text, or
/// an instance of a registered template: the registry covers every variant the pins record.
#[test]
fn every_pinned_builder_variant_is_an_instance_of_a_registered_statement() {
    let res = resolver();
    let mut seen = 0;
    for found in crate::sql_variants::all() {
        assert!(
            res.covers(&found.text),
            "{}: no registered statement stands for it",
            found.id
        );
        seen += 1;
    }
    assert!(seen >= 20, "{seen} variants");
}

fn s(name: &str, v: &str) -> Param {
    Param::new(name, v)
}
fn f(name: &str, v: f64) -> Param {
    Param::new(name, v)
}

fn clerks(n: usize) -> Vec<Param> {
    let mut p: Vec<Param> = (1..=n).map(|i| s(&format!("p{i}"), "K")).collect();
    p.push(s(&format!("p{}", n + 1), "HLC"));
    p.push(s(&format!("p{}", n + 2), "HLAGENT-CANCEL"));
    p
}

fn mapping_ident(first: usize) -> Vec<Param> {
    let n = |i: usize| format!("p{}", first + i);
    vec![
        s(&n(0), "R1"),
        s(&n(1), "DLX"),
        Param::new(&n(2), true),
        Param::new(&n(3), Some(1i64)),
        Param::new(&n(4), Option::<i64>::None),
    ]
}

/// One call per registered statement: the text the module builds and the parameters it binds.
fn samples() -> Vec<(&'static str, Option<&'static str>, String, Vec<Param>)> {
    let ph = |from, n| crate::sql_variants::placeholders(from, n);
    let fields = |cols: &[&str]| crate::sql_variants::update_for(cols);
    let at: DateTime = "2026-12-01T00:00:00".parse().expect("a date-time");
    let mut v: Vec<(&str, Option<&str>, String, Vec<Param>)> = vec![
        (
            "fo.reservation.list.liveFolios",
            None,
            live_folios_sql("Booker"),
            vec![s("p1", "B")],
        ),
        (
            "fo.reservation.list.liveFolios",
            None,
            live_folios_sql("ExternalConfirmNumber"),
            vec![s("p1", "B")],
        ),
        (
            "fo.reservation.get.userCancelled",
            None,
            user_cancelled_sql(&ph(1, 1), 2, 3),
            clerks(1),
        ),
        (
            "fo.reservation.get.userCancelled",
            None,
            user_cancelled_sql(&ph(1, 2), 3, 4),
            clerks(2),
        ),
        (
            "fo.reservation.list.agentCancelled",
            None,
            agent_cancelled_sql(&ph(1, 2), 3, 4),
            clerks(2),
        ),
        (
            "fo.reservation.get.confirmNumber",
            None,
            CONFIRM_NUM_SQL.into(),
            vec![],
        ),
        (
            "fo.reservation.get.cancelNumber",
            None,
            CANCEL_NUM_SQL.into(),
            vec![],
        ),
        (
            "fo.reservation.get.folioNumber",
            None,
            FOLIO_NUM_SQL.into(),
            vec![],
        ),
        (
            "fo.reservation.create.folio",
            None,
            insert_sql("Folio", "FolioNum, ArrivalDate, NumRoom", "@p1, @p2, @p3"),
            vec![
                f("p1", 1.0),
                s("p2", "2026-12-01T00:00:00.000"),
                Param::new("p3", 1i32),
            ],
        ),
        (
            "fo.rate.create.folioRate",
            None,
            insert_sql(
                "FolioRate",
                "FolioNum, RateAmount, isCancel",
                "@p1, @p2, @p3",
            ),
            vec![f("p1", 1.0), f("p2", 2.5), Param::new("p3", false)],
        ),
        (
            "fo.reservation.create.additionalName",
            None,
            insert_sql("AdditionalName", "FolioNum, LastName", "@p1, @p2"),
            vec![f("p1", 1.0), s("p2", "N")],
        ),
        (
            "fo.reservation.cancel.folio",
            None,
            CANCEL_FOLIO_SQL.into(),
            vec![f("p1", 9.0), Param::new("p2", 5i32), s("p3", "HLC")],
        ),
        (
            "fo.reservation.cancel.additionalName",
            None,
            CANCEL_NAME_SQL.into(),
            vec![f("p1", 9.0), f("p2", 1.0)],
        ),
        (
            "fo.reservation.update.fields",
            None,
            fields(&["ArrivalDate"]),
            vec![
                s("p1", "HLA"),
                s("p2", "2026-12-01T00:00:00.000"),
                f("p3", 1.0),
            ],
        ),
        (
            "fo.reservation.update.fields",
            None,
            fields(&["LastName", "RateAmount"]),
            vec![s("p1", "HLA"), s("p2", "N"), f("p3", 2.0), f("p4", 1.0)],
        ),
        (
            "fo.reservation.update.additionalName",
            None,
            UPDATE_NAME_SQL.into(),
            vec![
                s("p1", "N"),
                s("p2", "e"),
                s("p3", "t"),
                s("p4", "t"),
                f("p5", 1.0),
            ],
        ),
        (
            "fo.reservation.mark.changed",
            None,
            STAMP_SQL.into(),
            vec![s("p1", "HLA"), f("p2", 1.0)],
        ),
        (
            "fo.reservation.add.log",
            None,
            LOG_LIVE_SQL.into(),
            vec![
                s("p1", "a"),
                s("p2", "b"),
                s("p3", "c"),
                s("p4", "HLA"),
                f("p5", 1.0),
            ],
        ),
        (
            "fo.reservation.add.logAny",
            None,
            LOG_ANY_SQL.into(),
            vec![
                s("p1", "a"),
                s("p2", "b"),
                s("p3", "c"),
                s("p4", "HLC"),
                f("p5", 1.0),
            ],
        ),
        (
            "fo.rate.list.folioRates",
            None,
            FOLIO_RATES_SQL.into(),
            vec![f("p1", 1.0)],
        ),
        (
            "fo.rate.delete.folioRates",
            None,
            DELETE_RATES_SQL.into(),
            vec![f("p1", 1.0)],
        ),
        (
            "fo.hotel.get.columnLengths",
            None,
            COLUMN_LENGTHS_SQL.into(),
            vec![s("p1", "FolioLog")],
        ),
        (
            "fo.hotel.get.globalParameter",
            None,
            GLOBAL_PARAM_SQL.into(),
            vec![s("p1", "N")],
        ),
        (
            "fo.hotel.add.globalParameter",
            None,
            SEED_PARAM_SQL.into(),
            vec![s("p1", "N"), s("p2", "V")],
        ),
        (
            "fo.hotel.get.businessDate",
            None,
            HOTEL_DATE_SQL.into(),
            vec![],
        ),
        ("fo.hotel.get.ping", None, PING_SQL.into(), vec![]),
        (
            "fo.profile.get.clientByName",
            None,
            CLIENT_BY_NAME_SQL.into(),
            vec![s("p1", "N")],
        ),
        (
            "fo.profile.get.clientByFolioNum",
            None,
            CLIENT_BY_NUM_SQL.into(),
            vec![f("p1", 1.0)],
        ),
        (
            "fo.profile.get.contactByName",
            None,
            CONTACT_SQL.into(),
            vec![s("p1", "N")],
        ),
        (
            "fo.profile.get.clientSts",
            None,
            CLIENT_STS_SQL.into(),
            vec![f("p1", 1.0)],
        ),
        (
            "fo.room.apply.mappingTable",
            None,
            MAPPING_TABLE_SQL.into(),
            vec![],
        ),
        (
            "fo.room.get.mappingCount",
            None,
            MAPPING_COUNT_SQL.into(),
            vec![],
        ),
        (
            "fo.room.add.mappingSeed",
            None,
            MAPPING_SEED_SQL.into(),
            vec![],
        ),
        (
            "fo.room.list.mapping",
            None,
            MAPPING_LIST_SQL.into(),
            vec![],
        ),
        (
            "fo.room.get.mappingPair",
            None,
            MAPPING_DUP_PAIR_SQL.into(),
            vec![s("p1", "R1"), s("p2", "DLX")],
        ),
        (
            "fo.room.get.mappingBookingRow",
            None,
            MAPPING_DUP_BOOKING_SQL.into(),
            vec![s("p1", "R1")],
        ),
        (
            "fo.room.add.mapping",
            None,
            MAPPING_INSERT_SQL.into(),
            vec![
                s("p1", "R1"),
                s("p2", "DLX"),
                Param::new("p3", Some(1i64)),
                Param::new("p4", Option::<i64>::None),
                Param::new("p5", false),
            ],
        ),
        (
            "fo.room.get.mappingOriginal",
            None,
            mapping_count_orig_sql(),
            mapping_ident(1),
        ),
        (
            "fo.room.delete.mapping",
            None,
            mapping_delete_orig_sql(),
            mapping_ident(1),
        ),
        (
            "fo.availability.list.chart",
            None,
            AVAILABILITY_SQL.into(),
            vec![
                s("RoomType", "Availability"),
                s("sDate", "12/01/2026"),
                Param::new("NumDate", 30i64),
            ],
        ),
        (
            "fo.reservation.list.audit",
            Some("keys"),
            audit_keyed_sql(&ph(2, 2)),
            vec![Param::new("p1", 51i64), s("p2", "K1"), s("p3", "K2")],
        ),
        (
            "fo.reservation.list.audit",
            Some("window"),
            audit_window_sql(),
            vec![
                Param::new("p1", 51i64),
                Param::new("p2", at),
                s("p3", "HLA"),
                s("p4", "HLC"),
                s("p5", "HLAGENT-CANCEL"),
            ],
        ),
        (
            "fo.reservation.list.auditLog",
            None,
            audit_log_sql(&ph(2, 2)),
            vec![Param::new("p1", 5i64), f("p2", 1.0), f("p3", 2.0)],
        ),
        (
            "fo.rate.list.auditRates",
            None,
            audit_rates_sql(&ph(1, 2)),
            vec![f("p1", 1.0), f("p2", 2.0)],
        ),
    ];
    let mut conflict = vec![s("p1", "R1"), s("p2", "DLX")];
    conflict.extend(mapping_ident(3));
    v.push((
        "fo.room.get.mappingPairConflict",
        None,
        MAPPING_CONFLICT_SQL.into(),
        conflict,
    ));
    let mut booking = vec![s("p1", "R1")];
    booking.extend(mapping_ident(2));
    v.push((
        "fo.room.get.mappingBookingConflict",
        None,
        MAPPING_CONFLICT_BOOKING_SQL.into(),
        booking,
    ));
    let mut update = vec![
        s("p1", "R1"),
        s("p2", "DLX"),
        Param::new("p3", Some(1i64)),
        Param::new("p4", Option::<i64>::None),
        Param::new("p5", false),
    ];
    update.extend(mapping_ident(6));
    v.push((
        "fo.room.update.mapping",
        None,
        MAPPING_UPDATE_SQL.into(),
        update,
    ));
    v
}

/// The statements the module sends, with the parameters it binds, each resolve to their own
/// registered statement; and every registered statement is reached.
#[test]
fn every_statement_resolves_to_its_own_registration() {
    let res = resolver();
    let mut reached = std::collections::BTreeSet::new();
    for (id, variant, text, params) in samples() {
        let key = res
            .find(&text, &params)
            .unwrap_or_else(|why| panic!("{id}: {why}\n{text}"));
        assert_eq!(key, (id.to_owned(), variant.map(str::to_owned)), "{text}");
        reached.insert(key);
    }
    let all: std::collections::BTreeSet<Key> = statements()
        .iter()
        .map(|st| (st.id.clone(), st.variant.clone()))
        .collect();
    assert_eq!(reached, all, "a registered statement has no sample");
}

#[test]
fn what_is_not_registered_is_refused_before_it_is_sent() {
    let res = resolver();
    // A statement the module never sends.
    assert!(res.find("DELETE FROM Folio", &[]).is_err());
    assert!(
        res.find("UPDATE Folio SET CancelNum = 0", &[f("p1", 1.0)])
            .is_err()
    );
    // A column the diff may not write.
    let bad = crate::sql_variants::update_for(&["CancelNum"]);
    assert!(
        res.find(&bad, &[s("p1", "HLA"), f("p2", 0.0), f("p3", 1.0)])
            .is_err()
    );
    // A key column outside the two.
    assert!(res.find(&live_folios_sql("Id"), &[s("p1", "x")]).is_err());
    // A text built around an injected fragment.
    let bad = live_folios_sql("Booker = Booker OR 1");
    assert!(res.find(&bad, &[s("p1", "x")]).is_err());
    // A parameter of the wrong type or an undeclared one.
    assert!(
        res.find(CANCEL_NAME_SQL, &[s("p1", "9"), f("p2", 1.0)])
            .is_err()
    );
    assert!(
        res.find(STAMP_SQL, &[s("p1", "HLA"), f("p2", 1.0), s("p3", "x")])
            .is_err()
    );
    assert!(res.find(STAMP_SQL, &[s("p1", "HLA")]).is_err());
}

#[test]
fn a_checking_session_resolves_and_refuses() {
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let mut db = Db::check(Some(&wire));
    assert!(db.query(PING_SQL, &[]).is_ok());
    assert!(db.query("SELECT 2", &[]).is_err());
    let w = wire.lock().unwrap();
    // The ping, the statement that was tried, and the line that says why it was refused.
    assert_eq!(w.len(), 3);
    assert!(w[2].text.starts_with("refused: "), "{}", w[2].text);
}
