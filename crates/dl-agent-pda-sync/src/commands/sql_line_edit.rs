//! The line edits of [`OrderCommandUnit`](super::units::OrderCommandUnit) on the command's SQL connection and
//! transaction (RT-2107 slice 2): the facts a re-post needs and the in-place note of a sent line. A quantity change
//! and the note of an unsent line are a void plus a post with the legacy batches (the executor composes them), as the
//! legacy `SRsp_ChangeItemQty` did.

use dl_decimal::Decimal;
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

/// A new quantity on an unsent line, in place, as POS WIN `frmCheck.cmdChgQty_Click` (9503-9668) does it through
/// `mdlMain.SplitTrn(bChgQty)` (1037-1229): every amount of the row and of its modifier rows (`StsCode3`) keeps the
/// share of the units left (`SubR..TotalR` are not touched), a `PKGBAL` row takes the negated sum of its siblings, and
/// the row keeps its `TrnSeq`. Params: @CheckNo, @TrnSeq, @Qty, @Cashier, @RVCNo.
pub const SET_QTY: &str = r#"SET NOCOUNT ON;
-- frmCheck.cmdChgQty_Click 9624: the quantity the line already holds changes nothing.
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE TrnSeq = @TrnSeq AND CheckNo = @CheckNo AND TrnQty = @Qty)
BEGIN SELECT 1 AS LineQtyDone; RETURN; END;
-- 070 grants these columns; a store that has not run it again keeps the re-post (status 0, nothing written).
IF ISNULL(HAS_PERMS_BY_NAME(N'dbo.tmpTrn', N'OBJECT', N'UPDATE', N'TrnQty', N'COLUMN'), 0) = 0
BEGIN SELECT 0 AS LineQtyDone; RETURN; END;
DECLARE @Old FLOAT = (SELECT TrnQty FROM dbo.tmpTrn WHERE TrnSeq = @TrnSeq AND CheckNo = @CheckNo);
IF ISNULL(@Old, 0) = 0 BEGIN SELECT 0 AS LineQtyDone; RETURN; END;
DECLARE @Removed FLOAT = @Old - @Qty;

IF OBJECT_ID(N'dbo.TrnActivities') IS NOT NULL AND HAS_PERMS_BY_NAME(N'dbo.TrnActivities', N'OBJECT', N'INSERT') = 1
-- // lint:allow-tracked-write: INSERT INTO TrnActivities -- the POS transaction audit log, one 'SPLIT' row per changed line.
INSERT INTO dbo.TrnActivities (tTime, RVC, Cashier, CheckNo, ToCheckNo, TrnNo, ActCode, ActName, TrnAmount)
SELECT GETDATE(), @RVCNo, @Cashier, CheckNo, CheckNo, TrnSeq, 4, 'SPLIT', BaseTTL
  FROM dbo.tmpTrn
 WHERE CheckNo = @CheckNo AND (TrnSeq = @TrnSeq OR (StsCode3 = CAST(@TrnSeq AS VARCHAR(20)) AND TrnQty <> 0
       AND UPPER(LTRIM(RTRIM(ISNULL(StsCode4, '')))) <> 'PKGBAL'));

-- VB Math.Round (SplitTrn 1159-1189) rounds a half to the even number; T-SQL ROUND would round it away from zero.
UPDATE t
   SET BaseSrc  = v.Src,
       BaseSTax = v.STax,
       BaseTax  = v.Tax,
       BaseTTL  = v.Ttl,
       BaseSub  = v.Ttl - v.Src - v.Tax - v.STax,
       TrnOrg   = t.TrnOrg - m.Org,
       TrnBase  = t.TrnBase - m.Base,
       TrnPref  = t.TrnPref - m.Pref,
       TrnQty   = t.TrnQty - CASE WHEN t.TrnSeq = @TrnSeq THEN @Removed ELSE t.TrnQty * @Removed / @Old END,
       Split    = 1
  FROM dbo.tmpTrn t
  CROSS APPLY (SELECT MAX(CASE r.n WHEN 1 THEN r.v END) AS Src, MAX(CASE r.n WHEN 2 THEN r.v END) AS STax,
                      MAX(CASE r.n WHEN 3 THEN r.v END) AS Ttl, MAX(CASE r.n WHEN 4 THEN r.v END) AS Tax,
                      MAX(CASE r.n WHEN 5 THEN r.v END) AS Org, MAX(CASE r.n WHEN 6 THEN r.v END) AS Base,
                      MAX(CASE r.n WHEN 7 THEN r.v END) AS Pref
                 FROM (SELECT x.n, CASE WHEN x.v - FLOOR(x.v) = 0.5 THEN 2 * ROUND(x.v / 2, 0) ELSE ROUND(x.v, 0) END AS v
                         FROM (VALUES (1, ISNULL(t.BaseSrc, 0) / @Old * @Removed),
                                      (2, ISNULL(t.BaseSTax, 0) / @Old * @Removed),
                                      (3, t.BaseTTL / @Old * @Removed),
                                      (4, ISNULL(t.BaseTax, 0) / @Old * @Removed),
                                      (5, t.TrnOrg / @Old * @Removed),
                                      (6, t.TrnBase / @Old * @Removed),
                                      (7, t.TrnPref / @Old * @Removed)) x(n, v)) r) m
  CROSS APPLY (SELECT ISNULL(t.BaseSrc, 0) - m.Src AS Src, ISNULL(t.BaseSTax, 0) - m.STax AS STax, t.BaseTTL - m.Ttl AS Ttl) s
  -- SplitTrn 1177-1192: with a tax class the tax is taken again out of the new total.
  OUTER APPLY (SELECT TOP 1 s.Ttl * (c.TaxRate / 100.0) / (1 + c.TaxRate / 100.0) AS v
                 FROM dbo.TaxClassDef c WHERE c.TaxCode = t.TaxNo AND t.TaxNo > 0 AND c.TaxRate > 0 AND s.Ttl <> 0) x
  CROSS APPLY (SELECT s.Src, s.STax, s.Ttl,
                      CASE WHEN x.v IS NULL THEN ISNULL(t.BaseTax, 0) - m.Tax
                           WHEN x.v - FLOOR(x.v) = 0.5 THEN 2 * ROUND(x.v / 2, 0)
                           ELSE ROUND(x.v, 0) END AS Tax) v
 WHERE t.CheckNo = @CheckNo AND (t.TrnSeq = @TrnSeq OR (t.StsCode3 = CAST(@TrnSeq AS VARCHAR(20)) AND t.TrnQty <> 0
       AND UPPER(LTRIM(RTRIM(ISNULL(t.StsCode4, '')))) <> 'PKGBAL'));

-- frmCheck.cs:9663-9666: the package balance line.
UPDATE t
   SET BaseSub = CASE WHEN ISNULL(t.BaseSTax, 0) <> 0 THEN s.A1 ELSE ISNULL(s.A1, 0) + ISNULL(s.A4, 0) END,
       BaseTax = s.A2,
       BaseSrc = s.A3,
       BaseSTax = CASE WHEN ISNULL(t.BaseSTax, 0) <> 0 THEN s.A4 ELSE 0 END
  FROM dbo.tmpTrn t
  CROSS APPLY (SELECT SUM(o.BaseSub) * -1 AS A1, SUM(o.BaseTax) * -1 AS A2, SUM(o.BaseSrc) * -1 AS A3, SUM(o.BaseSTax) * -1 AS A4
                 FROM dbo.tmpTrn o
                WHERE o.CheckNo = @CheckNo AND o.StsCode3 = CAST(@TrnSeq AS VARCHAR(20)) AND o.TrnSeq <> t.TrnSeq) s
 WHERE t.CheckNo = @CheckNo AND t.StsCode3 = CAST(@TrnSeq AS VARCHAR(20))
   AND UPPER(LTRIM(RTRIM(ISNULL(t.StsCode4, '')))) = 'PKGBAL';

-- The line's unfired info row carries the quantity the kitchen slip and the void chit print.
UPDATE dbo.tmpTrnInfo SET OrderQty = @Qty WHERE TrnNo = @TrnSeq AND CheckNo = @CheckNo AND OrderQty IS NOT NULL;
IF COL_LENGTH(N'dbo.tmpTrnInfo', N'ChkQty') IS NOT NULL
   AND HAS_PERMS_BY_NAME(N'dbo.tmpTrnInfo', N'OBJECT', N'UPDATE', N'ChkQty', N'COLUMN') = 1
    EXEC sys.sp_executesql N'UPDATE dbo.tmpTrnInfo SET ChkQty = @Q WHERE TrnNo = @T AND CheckNo = @C;',
         N'@Q numeric(19,4), @T bigint, @C bigint', @Q = @Qty, @T = @TrnSeq, @C = @CheckNo;

IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;
SELECT 1 AS LineQtyDone;"#;

/// The parameters of [`SET_QTY`].
pub fn set_qty_parameters(
    rvc_no: i32,
    check_no: i64,
    trn_seq: i64,
    qty: Decimal,
    cashier: &str,
) -> Vec<Param> {
    vec![
        Param::new("CheckNo", check_no),
        Param::new("TrnSeq", trn_seq),
        Param::new("Qty", qty),
        Param::new("Cashier", cashier.to_owned()),
        Param::new("RVCNo", rvc_no),
    ]
}

pub(super) fn set_line_qty(
    u: &mut SqlSiteCommandUnit<'_>,
    rvc_no: i32,
    check_no: i64,
    trn_seq: i64,
    qty: Decimal,
    cashier: &str,
    ctx: &Ctx,
) -> Result<bool> {
    let params = set_qty_parameters(rvc_no, check_no, trn_seq, qty, cashier);
    let r = sql::query(u.c, SET_QTY, &params, ctx)?;
    // The vendor procedure may answer its own sets first: the status is the last row.
    let status = r
        .sets()
        .iter()
        .filter(|s| sql::first_column_is(s, "LineQtyDone", 1))
        .flat_map(|s| s.rows())
        .last();
    Ok(match status {
        Some(row) => sql::int32(row, 0)? == 1,
        None => false,
    })
}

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
    sql::query(u.c, SET_NOTE, &set_note_parameters(trn_seq, note), ctx)?;
    Ok(true)
}
