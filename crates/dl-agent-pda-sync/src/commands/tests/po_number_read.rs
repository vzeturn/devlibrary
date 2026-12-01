//! The `pos.po_number_read` SQL (RT-1501) only reads and binds exactly its variables, and the
//! mask keeps the room and hides the guest.

use super::super::po_number_read::{PoNumberRow, mask, masked};
use super::super::sql_po_number_read::*;
use super::sql::{bound, free};

#[test]
fn po_number_read_sql_only_reads() {
    for read in [COLUMN_SQL, SQL] {
        assert!(read.starts_with("SELECT"), "{read}");
        let upper = read.to_ascii_uppercase();
        for verb in [
            "INSERT",
            "UPDATE",
            "DELETE",
            "MERGE",
            "EXEC",
            "INTO",
            "BEGIN TRAN",
        ] {
            assert!(!upper.contains(verb), "{verb} in {read}");
        }
    }
}

#[test]
fn po_number_read_sql_binds_exactly_its_variables() {
    for (sql, params) in [
        (COLUMN_SQL, Vec::new()),
        (SQL, parameters(Some(400000101), 21)),
        (SQL, parameters(None, 21)),
    ] {
        assert_eq!(free(sql, true), bound(&params), "{sql}");
    }
}

#[test]
fn po_number_read_mask_keeps_the_room_and_hides_the_rest() {
    let stars = |n: usize| "*".repeat(n);
    assert_eq!(mask("101-Nguyen Van An"), format!("101-N{}", stars(12)));
    assert_eq!(mask("A101-An"), "A101-A*");
    assert_eq!(mask("  202-Bo  "), "202-B*");
    assert_eq!(mask("101-An-Binh"), format!("101-A{}", stars(6)));
    assert_eq!(mask("101-"), "101-");
    assert_eq!(mask("101-Nguy\u{1ec5}n"), format!("101-N{}", stars(5)));
}

#[test]
fn po_number_read_mask_hides_a_value_without_a_room_whole() {
    let stars = |n: usize| "*".repeat(n);
    assert_eq!(mask("Nguyen Van An"), format!("N{}", stars(12)));
    assert_eq!(mask("Nguyen-Van"), format!("N{}", stars(9)));
    assert_eq!(mask("Room12345678-X"), format!("R{}", stars(13)));
    assert_eq!(mask("-An"), "-**");
    assert_eq!(mask(""), "");
    assert_eq!(mask("   "), "");
}

#[test]
fn po_number_read_masked_row_counts_the_unmasked_text_and_never_prints_it() {
    let row = PoNumberRow {
        rvc_no: 4,
        check_no: 400000101,
        po_number: " 101-Nguy\u{1ec5}n ".to_owned(),
    };
    let wire = masked(&row);
    assert_eq!(
        (wire.rvc_no, wire.check_no, wire.length, wire.empty),
        (4, 400000101, 10, false)
    );
    assert_eq!(wire.po_number_masked, "101-N*****");
    assert!(!format!("{row:?}").contains("Nguy"), "{row:?}");
    let blank = masked(&PoNumberRow {
        po_number: String::new(),
        ..row
    });
    assert_eq!(
        (blank.po_number_masked.as_str(), blank.length, blank.empty),
        ("", 0, true)
    );
}
