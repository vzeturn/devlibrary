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

/// 39 of R5 and R6a, 67 of R6b, 194 of R6c, 4 of the RT-2107 POS verbs,
/// 5 of RT-2195 (the void audit row, the empty-check cancel, the in-place line quantity, the merge's source close
/// and the lines a split takes),
/// 1 of RT-3050 (the money card debit and its give-back).
const STATEMENTS: usize = 311;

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

/// RT-2017 R6a: every statement a covered money verb sends, with the parameters the module builds,
/// is admitted; the texts behind a row (the check read of the answer) included.
#[test]
fn every_money_statement_resolves() {
    use super::super::batches_foc::FOC_SETTLE;
    use super::super::batches_folio::CHECK_REOPEN;
    use super::super::batches_void_closed::CHECK_VOID_CLOSED;
    use super::super::{
        batches_discount as bd, batches_money as bm, batches_other_pay as bo, sql_discount,
        sql_money, sql_money_card, sql_other_pay, sql_text as q,
    };
    use crate::contracts::wire as w;
    let rvc = || Param::new("RVCNo", 5i32);
    ok(q::CHECK_STATE, &[check_param()]);
    ok(q::CHECK_STATUS, &[rvc(), check_param()]);
    ok(q::READ_HEADER, &[rvc(), check_param()]);
    ok(q::CG_TRN_EXISTS, &[]);
    ok(q::READ_LINES, &[check_param()]);
    ok(q::READ_LINES_WITH_NOTES, &[check_param()]);
    let tender = w::OrderTenderAddPayload {
        rvc_no: 5,
        check_no: 1001,
        cashier: "C1".into(),
        payment_type: "CARD".into(),
        reference: Some("R".into()),
        card_type: Some(2),
        bill_no: Some("B1".into()),
        trn_code: Some(400),
        trn_sub: Some(1),
        ..Default::default()
    };
    ok(bm::TENDER_ADD, &sql_money::tender_add_parameters(&tender));
    ok(
        bm::TENDER_ADD,
        &sql_money::tender_add_parameters(&w::OrderTenderAddPayload::default()),
    );
    ok(
        FOC_SETTLE,
        &sql_money::foc_settle_parameters(&w::OrderFocSettlePayload {
            note: Some("n".into()),
            ..Default::default()
        }),
    );
    ok(
        bm::ROOM_CHARGE_ADD,
        &sql_money::room_charge_parameters(&w::OrderRoomChargePayload::default()),
    );
    ok(
        bm::TENDER_REMOVE,
        &sql_money::tender_remove_parameters(&w::OrderTenderRemovePayload::default()),
    );
    ok(
        bm::CHECK_CLOSE,
        &sql_money::check_close_parameters(&w::OrderCheckClosePayload::default()),
    );
    ok(
        CHECK_REOPEN,
        &sql_money::check_reopen_parameters(&w::OrderCheckReopenPayload::default()),
    );
    ok(
        CHECK_VOID_CLOSED,
        &sql_money::check_void_closed_parameters(&w::OrderCheckVoidClosedPayload::default()),
    );
    ok(
        bd::DISCOUNT_APPLY,
        &sql_discount::discount_apply_parameters(&w::OrderDiscountApplyPayload {
            target_trn_seq: Some(3),
            percent: Some(dl_decimal::Decimal::from(10)),
            reason: Some("r".into()),
            ..Default::default()
        }),
    );
    ok(
        bd::DISCOUNT_REMOVE,
        &sql_discount::discount_remove_parameters(&w::OrderDiscountRemovePayload::default()),
    );
    ok(
        bo::TIP_ADD,
        &sql_other_pay::tip_add_parameters(&w::OrderTipAddPayload::default()),
    );
    ok(
        bo::ROUNDING_SET,
        &sql_other_pay::rounding_set_parameters(&w::OrderRoundingSetPayload {
            amount: Some(dl_decimal::Decimal::from(5)),
            ..Default::default()
        }),
    );
    ok(
        &sql_money_card::issue_sql(),
        &sql_money_card::issue_parameters(&w::MoneyCardIssuePayload {
            holder_name: Some("Holder".into()),
            ..Default::default()
        })
        .unwrap(),
    );
    ok(
        &sql_money_card::top_up_sql(),
        &sql_money_card::top_up_parameters(&w::MoneyCardTopUpPayload::default()),
    );
    ok(
        &sql_money_card::balance_sql(),
        &sql_money_card::balance_parameters(&w::MoneyCardBalancePayload {
            before: Some(9),
            ..Default::default()
        }),
    );
    // A money text with a parameter of the wrong type is refused.
    assert!(
        check(
            bm::TENDER_REMOVE,
            &[Param::new("RVCNo", "5"), check_param()]
        )
        .is_err()
    );
}

fn check_param() -> Param {
    Param::new("CheckNo", 1001i64)
}

/// RT-2017 R6a: in a checking scope a statement the registry does not know is refused before it
/// is sent, inside the verb's transaction; the error rolls that transaction back (the store's
/// own frame), so what was sent before it never commits.
#[test]
fn a_refused_statement_mid_transaction_sends_nothing_and_rolls_back() {
    use dl_tds::fake::{FakeServer, Script};
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_POS;Encrypt=false;Connect Timeout=5;User ID=u;Password=p",
        srv.addr().port()
    );
    let cfg: dl_tds::Config = dsn.parse().unwrap();
    let mut c = dl_tds::Client::connect(&cfg).unwrap();
    let ctx = Ctx::background();
    let sent = |srv: &FakeServer| srv.attempts().iter().map(|a| a.requests).sum::<usize>();
    super::super::sql::begin(&mut c).unwrap();
    let r = super::guard::scoped(true, None, || -> crate::commands::Result<()> {
        super::super::sql::query(
            &mut c,
            super::super::sql_text::CHECK_STATE,
            &[check_param()],
            &ctx,
        )?;
        super::super::sql::execute(&mut c, "DELETE FROM dbo.TmpTrn;", &[], &ctx)?;
        Ok(())
    });
    let e = r.expect_err("the unknown statement is refused");
    assert!(e.to_string().contains("registry:"), "{e}");
    assert_eq!(sent(&srv), 2, "BEGIN and the admitted statement only");
    super::super::sql::rollback(&mut c).unwrap();
    assert_eq!(sent(&srv), 3, "then the rollback, never a COMMIT");
    assert!(!super::guard::checking(), "the scope ends with the verb");
}
