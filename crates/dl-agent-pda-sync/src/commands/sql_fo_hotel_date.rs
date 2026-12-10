//! [`FoHotelDateSource`] on the store (RT-1610 S102): the RVC's `Para` `Cur*` business date and
//! the hotel date of its Front Office database. The FO database is the RVC's `Para InterfaceDB`
//! with `InterfaceType` 1, checked like the FO send (`read_interface`: `^[A-Za-z0-9_]+$`,
//! `HAS_DBACCESS`, bracketed, the only interpolated text). SELECT only, no transaction; the
//! `HotelParameter` read needs script 245.
//!
//! The interface gate ([`read_interface`], [`HOTEL_DATE_SQL`]) is the FO send's own
//! (`txn.fo_post_batch`, `sql_fo_post_batch`), shared rather than copied.

use dl_tds::{Param, Row, Value};

use super::error::{CommandError, Result};
use super::fo_common::day;
use super::fo_hotel_date::{FoHotelDateRead, FoHotelDateSource, pos_day};
use super::fo_post_batch::FoInterface;
use super::sql;
use super::sql_fo_post_batch::{HOTEL_DATE_SQL, read_interface};
use super::sql_store::SqlSiteCommandStore;
use super::sql_txn_room_charge::fo;
use super::sqlreg::Reader;
use crate::contracts::wire::fo_hotel_date_reasons as why;
use crate::util::ctx::Ctx;

/// The RVC's POS business date parts (`Para` `CurYear`, `CurMonth`, `CurDay`), NULL when unset.
pub const POS_DATE_SQL: &str = concat!(
    "SELECT MAX(CASE WHEN ParaName = 'CurYear' THEN CASE WHEN ParaStr = '' THEN 0 WHEN ParaStr NOT LIKE '%[^0-9]%' AND LEN(ParaStr) <= 9 THEN CAST(ParaStr AS INT) END END) AS CurYear,\n",
    "       MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN ParaStr = '' THEN 0 WHEN ParaStr NOT LIKE '%[^0-9]%' AND LEN(ParaStr) <= 9 THEN CAST(ParaStr AS INT) END END) AS CurMonth,\n",
    "       MAX(CASE WHEN ParaName = 'CurDay' THEN CASE WHEN ParaStr = '' THEN 0 WHEN ParaStr NOT LIKE '%[^0-9]%' AND LEN(ParaStr) <= 9 THEN CAST(ParaStr AS INT) END END) AS CurDay\n",
    "  FROM dbo.Para\n",
    " WHERE RVC = @Rvc AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');"
);

fn part(row: &Row, i: usize) -> Result<Option<i32>> {
    sql::value(row, i).map(sql::to_i32).transpose()
}

/// The hotel date of a [`HOTEL_DATE_SQL`] answer as `yyyy-MM-dd`, `None` when there is none.
pub fn hotel_day(value: Option<&Value>) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v @ (Value::DateTime(_) | Value::Date(_))) => Ok(day(Some(v))),
        Some(other) => Err(CommandError::invalid(format!(
            "The store returned {} where a date was expected.",
            other.kind()
        ))),
    }
}

impl FoHotelDateSource for SqlSiteCommandStore {
    fn read(&self, rvc: i32, ctx: &Ctx) -> Result<FoHotelDateRead> {
        self.reading(ctx, |db| {
            let pos = db.read(POS_DATE_SQL, &[Param::new("Rvc", rvc)], ctx)?;
            let pos_date = match pos.rows().first() {
                Some(row) => pos_day(part(row, 0)?, part(row, 1)?, part(row, 2)?),
                None => None,
            };
            let read = |hotel_date: Option<String>, reason: Option<&str>| FoHotelDateRead {
                pos_date: pos_date.clone(),
                hotel_date,
                reason: reason.map(str::to_owned),
            };
            let database = match read_interface(db, rvc, ctx)? {
                FoInterface::Off => return Ok(read(None, Some(why::INTERFACE_OFF))),
                FoInterface::Unreachable => return Ok(read(None, Some(why::DATABASE_INVALID))),
                FoInterface::On(db) => db,
            };
            let hotel = db.read(&fo(HOTEL_DATE_SQL, &database), &[], ctx)?;
            Ok(match hotel_day(sql::scalar(&hotel))? {
                Some(d) => read(Some(d), None),
                None => read(None, Some(why::HOTEL_DATE_MISSING)),
            })
        })
    }
}
