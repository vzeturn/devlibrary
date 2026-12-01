//! `SqlPoNumberReadSource` (RT-1501): the `pos.po_number_read` SELECTs on the POS database
//! as `pda_sync` (SELECT on `tmpInvoice`, already granted to the order verbs). `PONumber` is
//! legacy varchar written TCVN3-encoded by `order.po_number`, so it is read as bytes and
//! decoded like every other SMILE text column; the caller masks it. Nothing is written and no
//! transaction is begun.

use dl_tds::{Client, Param, ParamValue};

use super::error::Result;
use super::po_number_read::{PoNumberRead, PoNumberReadSource, PoNumberRow};
use super::sql;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::table_command_reasons;
use crate::util::ctx::Ctx;

/// `NULL` when this SMILE build has no `tmpInvoice.PONumber` (the read is refused then).
pub const COLUMN_SQL: &str = "SELECT COL_LENGTH(N'dbo.tmpInvoice', N'PONumber');";

/// The row of `@CheckNo` even when its value is empty, or without it the non-empty values;
/// newest change first. `@Take` is the limit plus one (to tell `truncated`).
pub const SQL: &str = concat!(
    "SELECT TOP (@Take) RVC, CheckNo, CAST(PONumber AS varbinary(400)) AS PONumber\n",
    "  FROM dbo.tmpInvoice\n",
    " WHERE (@CheckNo IS NULL AND ISNULL(PONumber, '') <> '') OR CheckNo = @CheckNo\n",
    " ORDER BY LastChgTime DESC, CheckNo DESC;"
);

/// The parameters of [`SQL`].
pub fn parameters(check_no: Option<i64>, take: i32) -> Vec<Param> {
    vec![
        Param::new("Take", take),
        Param::new("CheckNo", ParamValue::I64(check_no)),
    ]
}

fn read_on(c: &mut Client, check_no: Option<i64>, take: i32, ctx: &Ctx) -> Result<PoNumberRead> {
    let probe = sql::query(c, COLUMN_SQL, &[], ctx)?;
    if sql::scalar(&probe).is_none() {
        return Ok(PoNumberRead::refused(
            table_command_reasons::SCHEMA_UNSUPPORTED,
        ));
    }
    let r = sql::query(c, SQL, &parameters(check_no, take), ctx)?;
    let rows = r
        .rows()
        .iter()
        .map(|row| {
            Ok(PoNumberRow {
                rvc_no: sql::int32(row, 0)?,
                check_no: sql::int64(row, 1)?,
                po_number: sql::bytes(row, 2).map(tcvn3::decode).unwrap_or_default(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(PoNumberRead {
        refusal: None,
        rows,
    })
}

impl PoNumberReadSource for SqlSiteCommandStore {
    fn read(&self, check_no: Option<i64>, take: i32, ctx: &Ctx) -> Result<PoNumberRead> {
        let mut c = self.open(ctx)?;
        let r = read_on(&mut c, check_no, take, ctx);
        self.release(c);
        r
    }
}
