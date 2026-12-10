//! The covered texts that the module sends only after a row of a first read (a database name, a
//! flag), with the parameters it builds for them: what the recorded-wire test sends one by one in
//! both modes, since its scripted server answers no rows.

use dl_tds::Param;

use super::super::{
    fo_inhouse, sql_fo_ar, sql_fo_guest_picture, sql_fo_post_batch, sql_meal_check,
    sql_meal_groups, sql_txn_room_charge,
};

/// `(text, parameters)` of every covered read that needs a row first, over two databases.
#[doc(hidden)]
pub fn behind_a_row() -> Vec<(String, Vec<Param>)> {
    let mut v = Vec::new();
    for db in ["SMILE_FO", "CT_Demo_FO"] {
        v.push((
            sql_txn_room_charge::fo(sql_fo_post_batch::HOTEL_DATE_SQL, db),
            Vec::new(),
        ));
        for q in ["101", "nguyen"] {
            let (text, params) = fo_inhouse::search_statement(q, 20);
            v.push((text.replace("{0}", &format!("[{db}]")), params));
        }
        for (by_number, q) in [(true, "1001"), (false, "acme")] {
            v.push((
                sql_fo_ar::statement(by_number, db),
                sql_fo_ar::parameters(q, 20),
            ));
        }
        v.push((
            sql_fo_guest_picture::guest_statement(db),
            sql_fo_guest_picture::guest_parameters("101", 7),
        ));
        v.push((
            sql_fo_guest_picture::picture_statement("SMILE_Picture"),
            sql_fo_guest_picture::picture_parameters(9, 0),
        ));
        v.push((
            sql_meal_check::read_statement(db),
            sql_meal_check::read_parameters("101", "2026-12-07"),
        ));
        for group in [None, Some("G1")] {
            let params = sql_meal_groups::parameters("2026-12-07", group);
            v.push((sql_meal_groups::groups_statement(db), params.clone()));
            v.push((sql_meal_groups::group_packages_statement(db), params));
        }
    }
    v
}
