//! Pins of the SQL the command units and the bootstrap checks build, one text per input of
//! their matrix (RT-2055 R1): the optional `CashierDef` columns in every combination, the
//! database name of every statement that takes one (the standard SMILE name and a
//! per-site `CT_..._FO` name, so the one interpolated token is visible), and list lengths of
//! 1 and 3. The fixed texts and the 33 `assets/sql` scripts are pinned by
//! `dl-agent-ops/tests/sql_pins.rs`. Regenerate on purpose with
//! `DL_WRITE_PINS=1 cargo test -p dl-agent-pda-sync sql_variants`.
//!
//! Not pinned here: the capture read statements, which `capture::sql_builder` composes from
//! the sync catalog at run time (their template literals are pinned).

use std::path::Path;

use dl_agent_ops::pins::{self, Found, variant};

use super::{
    sql_cashier, sql_fo_ar, sql_fo_guest_picture, sql_meal_check, sql_meal_groups, sql_money_card,
    sql_text, sql_txn_room_charge,
};
use crate::bootstrap::{
    admin, bo_grant_checks, change_tracking, exists_sql, fo_picture_check, fo_room_charge_check,
};
use crate::bootstrap::{money_card_check, narrow_check, post_grant_checks};
use crate::staff::source::CashierColumns;

const DBS: [&str; 2] = ["SMILE_FO", "CT_Demo_FO"];

fn all() -> Vec<Found> {
    let mut v = Vec::new();
    for has_is_disable in [false, true] {
        for has_security in [false, true] {
            for full_name_is_unicode in [false, true] {
                let c = CashierColumns {
                    has_is_disable,
                    has_security,
                    full_name_is_unicode,
                };
                let k = format!(
                    "disable={has_is_disable},security={has_security},unicode={full_name_is_unicode}"
                );
                v.push(variant(
                    &format!("cashier.insert_sql({k})"),
                    &sql_cashier::insert_sql(c),
                ));
                for pin in [false, true] {
                    v.push(variant(
                        &format!("cashier.update_sql({k},pin={pin})"),
                        &sql_cashier::update_sql(c, pin),
                    ));
                }
            }
        }
    }
    for db in DBS {
        for by_number in [false, true] {
            v.push(variant(
                &format!("fo_ar.statement(by_number={by_number},{db})"),
                &sql_fo_ar::statement(by_number, db),
            ));
        }
        // RT-2017 R5: the in-house search is two `concat!` texts over a macro, so the scanner
        // pins its parts only; the registry pins the whole text through these variants.
        for (kind, query) in [("number", "101"), ("name", "nguyen")] {
            let (text, _) = super::fo_inhouse::search_statement(query, 20);
            v.push(variant(
                &format!("fo_inhouse.search_statement({kind},{db})"),
                &text.replace("{0}", &format!("[{db}]")),
            ));
        }
        v.push(variant(
            &format!("guest_picture.guest_statement({db})"),
            &sql_fo_guest_picture::guest_statement(db),
        ));
        v.push(variant(
            &format!("guest_picture.picture_statement({db})"),
            &sql_fo_guest_picture::picture_statement(db),
        ));
        v.push(variant(
            &format!("meal_check.read_statement({db})"),
            &sql_meal_check::read_statement(db),
        ));
        v.push(variant(
            &format!("meal_check.insert_statement({db})"),
            &sql_meal_check::insert_statement(db),
        ));
        v.push(variant(
            &format!("meal_groups.groups_statement({db})"),
            &sql_meal_groups::groups_statement(db),
        ));
        v.push(variant(
            &format!("meal_groups.group_packages_statement({db})"),
            &sql_meal_groups::group_packages_statement(db),
        ));
        for n in [1, 3] {
            v.push(variant(
                &format!("txn_room_charge.reverse_sql({db},{n})"),
                &sql_txn_room_charge::reverse_sql(db, n),
            ));
        }
        v.push(variant(
            &format!("admin.fo_inhouse_grants_exists_query({db})"),
            &admin::fo_inhouse_grants_exists_query(db),
        ));
        v.push(variant(
            &format!("admin.post_to_smile_grants_exists_query({db})"),
            &admin::post_to_smile_grants_exists_query(db),
        ));
        v.push(variant(
            &format!("fo_room_charge.exists_query({db})"),
            &fo_room_charge_check::fo_room_charge_grants_exists_query(db),
        ));
        v.push(variant(
            &format!("post_grant_checks.ar_post_grants_query({db})"),
            &post_grant_checks::ar_post_grants_query(db),
        ));
        for table in ["Folio", "GroupFolio"] {
            v.push(variant(
                &format!("post_grant_checks.select_grant_query({db},{table})"),
                &post_grant_checks::select_grant_query(db, table),
            ));
            v.push(variant(
                &format!("fo_picture_check.select_grant_query({db},{table})"),
                &fo_picture_check::select_grant_query(db, table),
            ));
        }
    }
    for bo in ["SMILE_BO", "CT_Demo_BO"] {
        v.push(variant(
            &format!("bo_grant_checks.stock_query({bo})"),
            &bo_grant_checks::stock_query(bo),
        ));
        v.push(variant(
            &format!("bo_grant_checks.count_query({bo})"),
            &bo_grant_checks::count_query(bo),
        ));
        v.push(variant(
            &format!("bo_grant_checks.receipt_query({bo})"),
            &bo_grant_checks::receipt_query(bo),
        ));
    }
    v.push(variant(
        "money_card.issue_sql",
        &sql_money_card::issue_sql(),
    ));
    v.push(variant(
        "money_card.top_up_sql",
        &sql_money_card::top_up_sql(),
    ));
    v.push(variant("money_card.pay_sql", &sql_money_card::pay_sql()));
    v.push(variant(
        "money_card.balance_sql",
        &sql_money_card::balance_sql(),
    ));
    // The concat!-built money batches and check reads the registry admits (RT-2017 R6a).
    v.push(variant(
        "batches_money.CHECK_CLOSE",
        super::batches_money::CHECK_CLOSE,
    ));
    v.push(variant(
        "batches_folio.CHECK_REOPEN",
        super::batches_folio::CHECK_REOPEN,
    ));
    v.push(variant(
        "batches_void_closed.CHECK_VOID_CLOSED",
        super::batches_void_closed::CHECK_VOID_CLOSED,
    ));
    v.push(variant("sql_text.READ_LINES", sql_text::READ_LINES));
    v.push(variant(
        "sql_text.READ_LINES_WITH_NOTES",
        sql_text::READ_LINES_WITH_NOTES,
    ));
    v.push(variant(
        "money_card_check.money_card_grants_query",
        &money_card_check::money_card_grants_query(),
    ));
    v.push(variant(
        "narrow_check.narrow_full_rw_query",
        &narrow_check::narrow_full_rw_query(),
    ));
    v.push(variant(
        "admin.money_grants_exists_query",
        &admin::money_grants_exists_query(),
    ));
    v.push(variant(
        "post_grant_checks.meal_check_grants_query",
        &post_grant_checks::meal_check_grants_query(),
    ));
    v.push(variant(
        "exists_sql.exists_query",
        &exists_sql::exists_query(),
    ));
    // The txn texts the registry admits (RT-2017 R6b): the snapshot savepoint, the counter floor
    // reads over their fixed tables and every template with typed holes.
    for sql in ["SAVE", "ROLLBACK"] {
        v.push(variant(
            &format!("sql_txn.savepoint({sql})"),
            &format!("{sql} TRANSACTION {};", super::sql_txn::SAVEPOINT),
        ));
    }
    for name in crate::contracts::wire::txn_counter_names::ALL {
        for (table, column, by_rvc, raw) in super::sql_txn_counters::backing(name) {
            v.push(variant(
                &format!("sql_txn_counters.in_use_sql({table})"),
                &super::sql_txn_counters::in_use_sql(table, column, *by_rvc, *raw)
                    .expect("a fixed table"),
            ));
        }
    }
    for (key, text) in super::sqlreg::table::txn_templates() {
        v.push(variant(&key, &text));
    }
    // Every text of RT-2017 R6c the registry admits (templates as registered, texts over a
    // database placeholder over CT_Demo_FO): builder outputs, composed texts and constants alike.
    for (key, text) in super::sqlreg::table::r6c_texts() {
        v.push(variant(&key, &text));
    }
    for n in [1, 3] {
        v.push(variant(
            &format!("sql_text.missing_columns_sql({n})"),
            &sql_text::missing_columns_sql(n),
        ));
        v.push(variant(
            &format!("change_tracking.probe_tables_sql({n})"),
            &change_tracking::probe_tables_sql(n),
        ));
    }
    v
}

#[test]
fn pda_sync_builder_variants_are_unchanged() {
    let found = all();
    assert!(found.len() >= 70, "{} variants", found.len());
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/pda-sync.variants.tsv");
    pins::check_or_write(&path, &found);
}
