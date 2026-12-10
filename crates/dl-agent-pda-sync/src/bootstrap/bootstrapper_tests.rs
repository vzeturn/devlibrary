//! Unit tests of the bootstrap step and script tables.

use super::*;

#[test]
fn every_step_has_its_embedded_script_in_order() {
    let ids: Vec<&str> = STEPS.iter().map(|s| s.id).collect();
    assert_eq!(
        ids,
        [
            "login",
            "user",
            "command_log",
            "sync_state",
            "grants",
            "command_grants",
            "order_grants",
            "order_grants_ow1c",
            "order_grants_ow1e",
            "sequence_grants",
            "master_grants",
            "cashier_master_grants",
            "txn_applied",
            "txn_grants",
            "txn_store_key",
            "txn_shift_grants",
            "fo_room_charge_grants",
            "txn_stock",
            "bo_stock_grants",
            "bo_count_grants",
            "bo_receipt_grants",
            "money_grants",
            "fo_inhouse_grants",
            "post_to_smile_grants",
            "po_number_grants",
            "money_card_grants",
            "fo_picture_grants",
            "fo_post_log",
            "fo_post_grants",
            "ar_post_log",
            "ar_post_grants",
            "meal_grants",
            "ar_correction_log",
            "ar_correction_grants",
            "narrow_full_rw"
        ]
    );
    for s in &STEPS {
        let sql = read_script(s.resource_name).unwrap();
        assert!(!sql.is_empty(), "{}", s.id);
    }
    assert!(
        read_script("Sql.010_login.sql")
            .unwrap()
            .contains("{{PASSWORD}}")
    );
    assert!(read_script("Sql.999.sql").is_none());
    assert!(STEPS[0].server_level && STEPS[1..].iter().all(|s| !s.server_level));
}

#[test]
fn passwords_are_long_and_from_the_alphabet() {
    let p = generate_password().unwrap();
    assert_eq!(p.len(), 35);
    assert!(p.starts_with("Aa1"));
    assert!(p[3..].chars().all(|c| PASSWORD_ALPHABET.contains(c)));
    assert_ne!(p, generate_password().unwrap());
}

#[test]
fn the_preferred_database_comes_first_and_system_databases_never() {
    let dbs: Vec<String> = ["master", "A_POS", "smile_pos", "tempdb", "Z"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(order(&dbs, "SMILE_POS"), ["smile_pos", "A_POS", "Z"]);
}
