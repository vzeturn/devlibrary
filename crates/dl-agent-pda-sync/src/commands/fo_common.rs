//! Front Office helpers shared by the read verbs of the FO family (`fo.ar_search`,
//! `fo.guest_picture`, `fo.hotel_date`, `fo.meal_package`, `fo.meal_groups`): the RVC's Front
//! Office database name and the checks `fo.inhouse_search` already uses
//! ([`fo_inhouse`](super::fo_inhouse)), plus the pieces its source keeps private.

use dl_tds::{Client, Param, Value};

use super::error::Result;
pub use super::fo_inhouse::{
    DATABASE_ACCESS_SQL, DEFAULT_DATABASE, INTERFACE_DB_SQL, is_database_name, resolve_database,
};
use super::sql;
use crate::util::ctx::Ctx;

/// The Front Office database name of `rvc`, unchecked: its `Para InterfaceDB`, else
/// [`DEFAULT_DATABASE`].
pub fn configured_database(c: &mut Client, rvc: i32, ctx: &Ctx) -> Result<String> {
    let r = sql::query(c, INTERFACE_DB_SQL, &[Param::new("Rvc", rvc)], ctx)?;
    Ok(match sql::scalar(&r) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => DEFAULT_DATABASE.to_owned(),
    })
}

/// `HAS_DBACCESS(name) = 1`: only 1 (usable) counts, not `DB_ID` (G-03).
pub fn has_access(c: &mut Client, name: &str, ctx: &Ctx) -> Result<bool> {
    let access = sql::query(
        c,
        DATABASE_ACCESS_SQL,
        &[sql::text_param("Name", Some(name))],
        ctx,
    )?;
    Ok(matches!(sql::scalar(&access), Some(Value::I32(1))))
}

/// A date column as `yyyy-MM-dd`, `None` when NULL or not a date.
pub fn day(value: Option<&Value>) -> Option<String> {
    let (y, m, d) = match value? {
        Value::DateTime(t) => (t.year(), u8::from(t.month()), t.day()),
        Value::Date(t) => (t.year(), u8::from(t.month()), t.day()),
        _ => return None,
    };
    Some(format!("{y:04}-{m:02}-{d:02}"))
}
