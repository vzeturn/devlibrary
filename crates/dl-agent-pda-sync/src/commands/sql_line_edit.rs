//! The line edits of [`OrderCommandUnit`](super::units::OrderCommandUnit) on the command's SQL connection and
//! transaction (RT-2107 slice 2): the facts a re-post needs and the in-place note of a sent line. A quantity change
//! and the note of an unsent line are a void plus a post with the legacy batches (the executor composes them), as the
//! legacy `SRsp_ChangeItemQty` did.

use dl_tds::Param;

use super::error::Result;
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::sql_text as q;
use super::units::{LineEditFacts, OrderLineFacts};
use crate::contracts::mapping::tcvn3;
use crate::util::ctx::Ctx;
use crate::util::store_text;

/// The line as a re-post needs it: `TrnCode`, sent, discounted (`DscRef`), child (`Rsv1`), `ItemCode`, `TrnQty`,
/// the `PostITrn @Price` (`OrgPrice` / `DecDiv` of the item currency, as the post's merge compares it), seat
/// (`MealPeriod`), `ItemDef.OpenItem` and `TrnDesc` (TCVN3 bytes). Params: @RVCNo, @CheckNo, @TrnSeq.
pub const LINE_EDIT_FACTS: &str = concat!(
    "SELECT t.TrnCode, CASE WHEN i.POrderTime IS NOT NULL OR ISNULL(i.PToOrder, 0) = 1 THEN 1 ELSE 0 END, ",
    "CASE WHEN ISNULL(t.DscRef, 0) <> 0 THEN 1 ELSE 0 END, CASE WHEN ISNULL(RTRIM(t.Rsv1), '') <> '' THEN 1 ELSE 0 END, ",
    "RTRIM(t.ItemCode), CAST(t.TrnQty AS DECIMAL(19, 4)), ",
    "CAST(CAST(ISNULL(t.OrgPrice, 0) AS DECIMAL(19, 4)) / CAST(CASE WHEN ISNULL(c.DecDiv, 0) = 0 THEN 1 ELSE c.DecDiv END AS DECIMAL(19, 4)) AS DECIMAL(19, 4)), ",
    "CAST(ISNULL(t.MealPeriod, 0) AS INT), CAST(ISNULL(d.OpenItem, 0) AS INT), CAST(t.TrnDesc AS VARBINARY(510)) ",
    "FROM dbo.tmpTrn t OUTER APPLY (SELECT TOP 1 ti.POrderTime, ti.PToOrder FROM dbo.tmpTrnInfo ti ",
    "WHERE ti.TrnNo = t.TrnSeq AND ti.CheckNo = t.CheckNo) i ",
    "LEFT JOIN dbo.ItemDef d ON d.ICode = t.ItemCode LEFT JOIN dbo.CurrencyDef c ON c.CrCode = d.ICurrency ",
    "WHERE t.CheckNo = @CheckNo AND t.TrnSeq = @TrnSeq AND t.RVC = @RVCNo;"
);

/// The kitchen note of a line (`CGTrn` code 0, TCVN3 bytes). Param: @TrnSeq.
pub const LINE_NOTE: &str = "SELECT TOP 1 CAST(CGName AS VARBINARY(300)) FROM dbo.CGTrn WHERE TrnNo = @TrnSeq AND CGCode = 0;";

/// The note of a sent line, in place (the legacy `spAddNoteItem`: one `CGTrn` code 0 row per line, the item post
/// writes it the same way). A sent line is never the target of the post's merge, so its `ISubCode` marker can stay.
/// `ItemCode` is left NULL as POS WIN does (frmItemInfo.cmdOK_Click writes `TrnNo,CGCode,CGName` only): the
/// vendor column is `bigint`, so an alphanumeric code (`ItemDef.ICode` is `char(12)`) failed with 8114 (RT-2195).
/// Params: @TrnSeq, @Note.
pub const SET_NOTE: &str = r#"SET NOCOUNT ON;
DELETE FROM dbo.CGTrn WHERE TrnNo = @TrnSeq AND CGCode = 0;
IF LEN(LTRIM(RTRIM(ISNULL(@Note, N'')))) > 0
    INSERT INTO dbo.CGTrn ([TrnNo],[CGCode],[CGName])
    VALUES (@TrnSeq, 0, dbo.Unicode2TCVN(@Note));
SELECT 0 AS IsOut;"#;

/// The parameters of [`SET_NOTE`].
pub fn set_note_parameters(trn_seq: i64, note: &str) -> Vec<Param> {
    vec![
        Param::new("TrnSeq", trn_seq),
        sql::text_param("Note", Some(note)),
    ]
}

fn decoded(row: &dl_tds::Row, i: usize) -> Option<String> {
    sql::bytes(row, i)
        .map(|raw| store_text::clean(tcvn3::decode(raw)).trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn has_cg_trn(u: &mut SqlSiteCommandUnit<'_>, ctx: &Ctx) -> Result<bool> {
    let probe = sql::query(u.c, q::CG_TRN_EXISTS, &[], ctx)?;
    Ok(sql::scalar(&probe).map_or(Ok(0), sql::to_i32)? == 1)
}

pub(super) fn line_edit_facts(
    u: &mut SqlSiteCommandUnit<'_>,
    rvc_no: i32,
    check_no: i64,
    trn_seq: i64,
    ctx: &Ctx,
) -> Result<Option<LineEditFacts>> {
    let r = sql::query(
        u.c,
        LINE_EDIT_FACTS,
        &[
            Param::new("RVCNo", rvc_no),
            Param::new("CheckNo", check_no),
            Param::new("TrnSeq", trn_seq),
        ],
        ctx,
    )?;
    let Some(row) = r.rows().first() else {
        return Ok(None);
    };
    let open_item = sql::int32(row, 8)? == 1;
    let mut facts = LineEditFacts {
        line: OrderLineFacts {
            transaction_code: sql::text(row, 0),
            sent: sql::int32(row, 1)? == 1,
            discounted: sql::int32(row, 2)? == 1,
        },
        child: sql::int32(row, 3)? == 1,
        item_code: sql::text(row, 4).unwrap_or_default().trim().to_owned(),
        qty: sql::number(row, 5)?,
        price: sql::number(row, 6)?,
        seat_no: sql::int32(row, 7)?,
        open_name: if open_item { decoded(row, 9) } else { None },
        note: None,
    };
    if has_cg_trn(u, ctx)? {
        let n = sql::query(u.c, LINE_NOTE, &[Param::new("TrnSeq", trn_seq)], ctx)?;
        facts.note = n.rows().first().and_then(|row| decoded(row, 0));
    }
    Ok(Some(facts))
}

pub(super) fn set_line_note(
    u: &mut SqlSiteCommandUnit<'_>,
    trn_seq: i64,
    note: &str,
    ctx: &Ctx,
) -> Result<bool> {
    if !has_cg_trn(u, ctx)? {
        return Ok(false);
    }
    sql::query(
        u.c,
        SET_NOTE,
        &set_note_parameters(trn_seq, note),
        ctx,
    )?;
    Ok(true)
}
