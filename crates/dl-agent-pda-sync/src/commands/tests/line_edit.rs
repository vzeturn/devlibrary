//! The line edit SQL (RT-2107 slice 2): bound exactly its free parameters, the note written as the item post writes
//! it, and the facts read on the same line keys as the void.

use super::sql::{bound, free};
use crate::commands::params as p;

#[test]
fn the_note_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::set_note_parameters(300_000_004, "Ít đá")),
        free(p::LINE_EDIT_SET_NOTE, true)
    );
}

#[test]
fn the_note_is_one_cgtrn_code_0_row_encoded_like_the_item_post() {
    let sql = p::LINE_EDIT_SET_NOTE;
    let delete = sql
        .find("DELETE FROM dbo.CGTrn WHERE TrnNo = @TrnSeq AND CGCode = 0;")
        .unwrap();
    let insert = sql
        .find("VALUES (@TrnSeq, 0, dbo.Unicode2TCVN(@Note));")
        .unwrap();
    // POS WIN writes no ItemCode (vendor column bigint, ICode char(12): 8114 on TST01, RT-2195).
    assert!(sql.contains("INSERT INTO dbo.CGTrn ([TrnNo],[CGCode],[CGName])"));
    assert!(!sql.contains("@ItemCode"));
    assert!(delete < insert, "the old note goes first");
    assert!(
        sql.contains("IF LEN(LTRIM(RTRIM(ISNULL(@Note, N'')))) > 0"),
        "blank clears"
    );
    assert!(p::LINE_EDIT_NOTE.contains("WHERE TrnNo = @TrnSeq AND CGCode = 0"));
}

#[test]
fn the_facts_read_the_line_the_void_reads() {
    let sql = p::LINE_EDIT_FACTS;
    assert!(sql.ends_with("WHERE t.CheckNo = @CheckNo AND t.TrnSeq = @TrnSeq AND t.RVC = @RVCNo;"));
    // The post's merge compares OrgPrice = @Price * DecDiv: the re-post price is its inverse.
    assert!(sql.contains("ISNULL(t.OrgPrice, 0)"));
    assert!(sql.contains("c.DecDiv"));
    assert!(
        sql.contains("ISNULL(RTRIM(t.Rsv1), '') <> ''"),
        "a component is not editable"
    );
    assert!(
        sql.contains("ISNULL(t.DscRef, 0) <> 0"),
        "a discounted line is refused"
    );
}
