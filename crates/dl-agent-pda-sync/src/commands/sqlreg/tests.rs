use std::path::Path;

use dl_tds::{Param, ParamValue};

use super::super::{
    fo_common, fo_inhouse, pos_bills, pos_revenue, sql_fo_ar, sql_fo_guest_picture,
    sql_fo_post_batch, sql_meal_check, sql_meal_groups, sql_po_number_read, sql_txn_room_charge,
};
use super::{Db, Reader, SqlMode, db_names, resolver, statements};
use crate::util::ctx::Ctx;

/// The sha256 of every pinned text of the crate (literals, files and builder variants).
fn pinned() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins");
    let mut out = Vec::new();
    for f in ["pda-sync.tsv", "pda-sync.variants.tsv"] {
        let text = std::fs::read_to_string(dir.join(f)).expect("a pin file");
        for l in text.lines() {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() == 4 {
                out.push(c[2].to_owned());
            }
        }
    }
    out
}

#[test]
fn every_registered_text_is_a_pinned_text() {
    let pins = pinned();
    let mut n = 0;
    for st in statements().iter() {
        n += 1;
        let key = st.key();
        if st.dynamic_dbs.is_empty() {
            assert!(pins.contains(&st.sha256()), "{key}: not a pinned text");
            continue;
        }
        // A builder over a site's database is pinned as its variant over `CT_Demo_FO`; a
        // constant is pinned with its `{0}` / `{1}` token.
        let names = st
            .dynamic_dbs
            .iter()
            .map(|d| (d.clone(), "CT_Demo_FO".to_owned()))
            .collect();
        let rendered = st.render(&names).expect("renders");
        let mut ok = pins.contains(&dl_agent_ops::sha256_hex(rendered.as_bytes()));
        for token in ["{0}", "{1}"] {
            let mut raw = st.text.clone();
            for d in &st.dynamic_dbs {
                raw = raw.replace(&format!("{{{d}}}"), token);
            }
            ok |= pins.contains(&dl_agent_ops::sha256_hex(raw.as_bytes()));
        }
        assert!(ok, "{key}: neither its variant nor its constant is pinned");
    }
    assert_eq!(n, STATEMENTS, "the registered statements");
}

const STATEMENTS: usize = 20;

fn check(text: &str, params: &[Param]) -> Result<(), String> {
    let mut db = Db::check(None);
    db.read(text, params, &Ctx::background())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn ok(text: &str, params: &[Param]) {
    if let Err(e) = check(text, params) {
        panic!("{e}: {}", text.chars().take(80).collect::<String>());
    }
}

#[test]
fn every_read_the_module_builds_resolves() {
    ok(
        pos_revenue::DAILY_REVENUE,
        &pos_revenue::daily_revenue_parameters(5, "2026-12-01", "2026-12-07"),
    );
    ok(
        pos_bills::POS_BILLS,
        &pos_bills::pos_bill_parameters(5, "2026-12-07", Some(500)),
    );
    ok(
        pos_bills::POS_BILL_TENDERS,
        &pos_bills::pos_bill_parameters(5, "2026-12-07", None),
    );
    ok(sql_po_number_read::COLUMN_SQL, &[]);
    ok(
        sql_po_number_read::SQL,
        &sql_po_number_read::parameters(None, 50),
    );
    ok(
        sql_po_number_read::SQL,
        &sql_po_number_read::parameters(Some(42), 1),
    );
    let rvc = [Param::new("Rvc", 5)];
    ok(super::super::sql_fo_hotel_date::POS_DATE_SQL, &rvc);
    ok(sql_fo_post_batch::INTERFACE_SQL, &rvc);
    ok(fo_inhouse::INTERFACE_DB_SQL, &rvc);
    ok(sql_fo_ar::AR_DATABASE_SQL, &rvc);
    ok(
        fo_common::DATABASE_ACCESS_SQL,
        &[super::super::sql::text_param("Name", Some("SMILE_FO"))],
    );
    for db in ["SMILE_FO", "CT_Demo_FO", "SMILE_Picture"] {
        ok(
            &sql_txn_room_charge::fo(sql_fo_post_batch::HOTEL_DATE_SQL, db),
            &[],
        );
        for q in ["101", "nguyen"] {
            let (text, params) = fo_inhouse::search_statement(q, 20);
            ok(&text.replace("{0}", &format!("[{db}]")), &params);
            ok(
                &sql_fo_ar::statement(fo_inhouse_number(q), db),
                &sql_fo_ar::parameters(q, 20),
            );
        }
        ok(
            &sql_fo_guest_picture::guest_statement(db),
            &sql_fo_guest_picture::guest_parameters("101", 7),
        );
        ok(
            &sql_fo_guest_picture::picture_statement(db),
            &sql_fo_guest_picture::picture_parameters(9, 0),
        );
        ok(
            &sql_meal_check::read_statement(db),
            &sql_meal_check::read_parameters("101", "2026-12-07"),
        );
        for group in [None, Some("G1")] {
            let params = sql_meal_groups::parameters("2026-12-07", group);
            ok(&sql_meal_groups::groups_statement(db), &params);
            ok(&sql_meal_groups::group_packages_statement(db), &params);
        }
    }
}

fn fo_inhouse_number(q: &str) -> bool {
    super::super::fo_ar::is_number(q)
}

#[test]
fn a_text_or_a_parameter_outside_the_registration_is_refused() {
    // A write of the command units is not a registered read.
    assert!(
        check(
            "DELETE FROM dbo.Para WHERE RVC = @Rvc;",
            &[Param::new("Rvc", 5)]
        )
        .is_err()
    );
    // An edited text.
    let edited = format!("{} -- x", pos_revenue::DAILY_REVENUE);
    assert!(
        check(
            &edited,
            &pos_revenue::daily_revenue_parameters(5, "2026-12-01", "2026-12-07")
        )
        .is_err()
    );
    // A parameter of another type, a missing one and an undeclared one.
    assert!(check(sql_fo_post_batch::INTERFACE_SQL, &[Param::new("Rvc", "5")]).is_err());
    assert!(check(sql_fo_post_batch::INTERFACE_SQL, &[]).is_err());
    assert!(
        check(
            sql_fo_post_batch::INTERFACE_SQL,
            &[Param::new("Rvc", 5), Param::new("X", 1)]
        )
        .is_err()
    );
    // A database name that is not a plain identifier never reaches the server.
    for db in ["srv].[db", "a b", "x;DROP TABLE y", "", "lnk.SMILE_FO"] {
        assert!(
            check(
                &sql_txn_room_charge::fo(sql_fo_post_batch::HOTEL_DATE_SQL, db),
                &[]
            )
            .is_err(),
            "{db}"
        );
    }
    // A four-part name in place of the bracketed database.
    let linked = sql_fo_post_batch::HOTEL_DATE_SQL.replace("{0}", "[srv].[SMILE_FO]");
    assert!(check(&linked, &[]).is_err());
    // A null where the statement wants a value.
    assert!(
        check(
            &sql_fo_guest_picture::guest_statement("SMILE_FO"),
            &[
                Param::new("Folio", ParamValue::I64(None)),
                Param::new("Room", ParamValue::VarChar(Some("1".into()))),
            ]
        )
        .is_err()
    );
}

#[test]
fn the_database_names_are_read_from_the_brackets() {
    let ph = ["fo".to_owned()];
    let names = db_names("A {fo}.x {fo}.y", &ph, "A [S1].x [S1].y").unwrap();
    assert_eq!(names["fo"], "S1");
    assert!(db_names("A {fo}.x {fo}.y", &ph, "A [S1].x [S2].y").is_none());
    assert!(db_names("A {fo}.x", &ph, "A S1.x").is_none());
    assert!(db_names("A {fo}.x", &ph, "B [S1].x").is_none());
    assert!(db_names("A {fo}.x", &ph, "A [S1].x;").is_none());
}

#[test]
fn every_op_runs_on_the_database_of_its_family() {
    for st in statements().iter() {
        let family = st.id.split('.').next().unwrap();
        let want = match st.family.as_str() {
            "SMILE_FO" => "fo",
            "SMILE_BO" => "bo",
            _ => "pos",
        };
        assert_eq!(family, want, "{}", st.id);
    }
    // The resolver keeps every statement.
    assert!(
        resolver()
            .stmt(&("fo.hotel.get.currentDate".into(), None))
            .is_some()
    );
}

#[test]
fn sql_mode_parses_the_two_values_only() {
    assert_eq!(SqlMode::parse("legacy"), Some(SqlMode::Legacy));
    assert_eq!(SqlMode::parse(" registry "), Some(SqlMode::Registry));
    assert_eq!(SqlMode::parse("Registry"), None);
    assert_eq!(SqlMode::default(), SqlMode::Legacy);
    assert_eq!(SqlMode::Registry.as_str(), "registry");
}
