//! The SQL side of the Change Tracking reader (RT-1318 S9): [`CtPort`] over dl-tds.
//!
//! The port keeps its own connection (its own [`SqlServerCaptureSource`]), because every
//! statement sets its isolation level and that setting stays on a connection: the polling
//! capture's reads must not inherit it. Every statement runs with the capture's lock
//! timeout and LOW deadlock priority. The changes are read under SNAPSHOT isolation when
//! the database allows it, else READ COMMITTED (row versions when RCSI is on), never
//! NOLOCK: a dirty row sent for a committed version would never be read again. Every value
//! is a parameter; table and column names pass [`quote`].

use std::sync::{Mutex, PoisonError};

use dl_tds::Param;

use super::ct_reader::{CtChange, CtOp, CtPort, CtQuery};
use super::error::{CaptureError, Result};
use super::source::{SourceQuery, VendorRow};
use super::sql_builder::quote;
use super::sql_server_source::{SqlServerCaptureSource, SqlServerSourceOptions};
use super::util::contains_ignore_case;
use crate::contracts::mapping::RawValue;
use crate::util::ctx::Ctx;

/// The database's current version.
pub const CURRENT_VERSION_SQL: &str = "SELECT CHANGE_TRACKING_CURRENT_VERSION() AS v";

/// The oldest version a table's changes can still be read from (`@n` = `dbo.{table}`).
pub const MIN_VALID_SQL: &str = "SELECT CHANGE_TRACKING_MIN_VALID_VERSION(OBJECT_ID(@n, 'U')) AS v";

/// The primary key columns of a table in key order (`@n` = `dbo.{table}`).
pub const PRIMARY_KEY_SQL: &str = "SELECT c.name AS v FROM sys.indexes i \
     JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
     WHERE i.object_id = OBJECT_ID(@n, 'U') AND i.is_primary_key = 1 ORDER BY ic.key_ordinal";

/// Whether the database allows SNAPSHOT isolation (1).
pub const SNAPSHOT_STATE_SQL: &str = "SELECT CAST(snapshot_isolation_state AS int) AS v \
     FROM sys.databases WHERE database_id = DB_ID()";

/// Result column: `SYS_CHANGE_VERSION`.
pub const VERSION_COLUMN: &str = "__ct_ver";
/// Result column: `SYS_CHANGE_OPERATION`.
pub const OP_COLUMN: &str = "__ct_op";
/// Result column: 1 when the changed row still exists.
pub const FOUND_COLUMN: &str = "__ct_found";

/// Result column of the `i`-th primary key column as Change Tracking reports it.
pub fn key_alias(i: usize) -> String {
    format!("__ct_k{i}")
}

const READ_COMMITTED: &str = "READ COMMITTED";
const SNAPSHOT: &str = "SNAPSHOT";

/// The changes of `table` after `@after` up to `@upto`, left-joined to the table on
/// `keys` (deletes have no row), with `columns` of the row (`bytes` as stored bytes), in
/// version order; `limited`: only the first `@n` (RT-1318 S10 paging).
pub fn changes_sql(
    table: &str,
    keys: &[String],
    columns: &[String],
    bytes: &[String],
    limited: bool,
) -> Result<String> {
    if keys.is_empty() {
        return Err(CaptureError::argument(format!(
            "{table}: change tracking needs a primary key"
        )));
    }
    let tbl = quote(table)?;
    let quoted_keys = keys.iter().map(|k| quote(k)).collect::<Result<Vec<_>>>()?;
    let mut list = vec![
        format!("CT.SYS_CHANGE_VERSION AS [{VERSION_COLUMN}]"),
        format!("CT.SYS_CHANGE_OPERATION AS [{OP_COLUMN}]"),
        format!(
            "CASE WHEN T.{} IS NULL THEN 0 ELSE 1 END AS [{FOUND_COLUMN}]",
            quoted_keys[0]
        ),
    ];
    for (i, k) in quoted_keys.iter().enumerate() {
        list.push(format!("CT.{k} AS [{}]", key_alias(i)));
    }
    for c in columns {
        let q = quote(c)?;
        if contains_ignore_case(bytes, c) {
            list.push(format!("CONVERT(varbinary(max), T.{q}) AS {q}"));
        } else {
            list.push(format!("T.{q}"));
        }
    }
    let on = quoted_keys
        .iter()
        .map(|k| format!("T.{k} = CT.{k}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let order = quoted_keys
        .iter()
        .map(|k| format!("CT.{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let top = if limited { "TOP (@n) " } else { "" };
    Ok(format!(
        "SELECT {top}{} FROM CHANGETABLE(CHANGES dbo.{tbl}, @after) AS CT \
         LEFT JOIN dbo.{tbl} AS T ON {on} \
         WHERE CT.SYS_CHANGE_VERSION <= @upto \
         ORDER BY CT.SYS_CHANGE_VERSION, {order}",
        list.join(", ")
    ))
}

fn take(row: &mut VendorRow, name: &str) -> RawValue {
    let key = row.get_ignore_case(name).map(|(k, _)| k.to_owned());
    key.and_then(|k| row.remove(&k)).unwrap_or(RawValue::Null)
}

fn int(v: &RawValue) -> Option<i64> {
    match v {
        RawValue::I64(n) => Some(*n),
        RawValue::I32(n) => Some(i64::from(*n)),
        RawValue::I16(n) => Some(i64::from(*n)),
        RawValue::U8(n) => Some(i64::from(*n)),
        _ => None,
    }
}

/// One result row of [`changes_sql`] as a change.
pub fn parse_change(mut raw: VendorRow, keys: &[String]) -> Result<CtChange> {
    let bad = |what: &str| CaptureError::invalid_operation(format!("change tracking row: {what}"));
    let version = int(&take(&mut raw, VERSION_COLUMN)).ok_or_else(|| bad("no version"))?;
    let op = match take(&mut raw, OP_COLUMN) {
        RawValue::String(s) => match s.trim() {
            "I" => CtOp::Insert,
            "U" => CtOp::Update,
            "D" => CtOp::Delete,
            other => return Err(bad(&format!("operation '{other}'"))),
        },
        _ => return Err(bad("no operation")),
    };
    let found = int(&take(&mut raw, FOUND_COLUMN)) == Some(1);
    let mut key = VendorRow::new();
    for (i, k) in keys.iter().enumerate() {
        key.insert(k.clone(), take(&mut raw, &key_alias(i)));
    }
    let row = (found && op != CtOp::Delete).then_some(raw);
    Ok(CtChange {
        version,
        op,
        key,
        row,
    })
}

fn first_int(rows: &[VendorRow]) -> Option<i64> {
    rows.first()
        .and_then(|r| r.get_ignore_case("v"))
        .and_then(|(_, v)| int(v))
}

/// [`CtPort`] over SQL Server.
pub struct SqlCtPort {
    source: SqlServerCaptureSource,
    snapshot: Mutex<Option<bool>>,
}

impl std::fmt::Debug for SqlCtPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlCtPort").finish_non_exhaustive()
    }
}

impl SqlCtPort {
    /// A port over its own connection with `options`. Nothing is opened until the first call.
    pub fn new(options: SqlServerSourceOptions) -> SqlCtPort {
        SqlCtPort {
            source: SqlServerCaptureSource::new(options),
            snapshot: Mutex::new(None),
        }
    }

    fn isolation(&self, ctx: &Ctx) -> Result<&'static str> {
        if let Some(on) = *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) {
            return Ok(if on { SNAPSHOT } else { READ_COMMITTED });
        }
        let rows = self
            .source
            .ct_rows(SNAPSHOT_STATE_SQL, &[], READ_COMMITTED, None, ctx)?;
        let on = first_int(&rows) == Some(1);
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = Some(on);
        Ok(if on { SNAPSHOT } else { READ_COMMITTED })
    }

    fn named(table: &str) -> Result<Param> {
        quote(table)?;
        Ok(Param::new("@n", format!("dbo.{table}")))
    }
}

impl CtPort for SqlCtPort {
    fn current_version(&self, ctx: &Ctx) -> Result<Option<i64>> {
        let rows = self
            .source
            .ct_rows(CURRENT_VERSION_SQL, &[], READ_COMMITTED, None, ctx)?;
        Ok(first_int(&rows))
    }

    fn min_valid_version(&self, table: &str, ctx: &Ctx) -> Result<Option<i64>> {
        let rows = self.source.ct_rows(
            MIN_VALID_SQL,
            &[Self::named(table)?],
            READ_COMMITTED,
            Some(table),
            ctx,
        )?;
        Ok(first_int(&rows))
    }

    fn primary_key(&self, table: &str, ctx: &Ctx) -> Result<Vec<String>> {
        let rows = self.source.ct_rows(
            PRIMARY_KEY_SQL,
            &[Self::named(table)?],
            READ_COMMITTED,
            Some(table),
            ctx,
        )?;
        rows.iter()
            .map(|r| match r.get_ignore_case("v") {
                Some((_, RawValue::String(s))) => Ok(s.clone()),
                _ => Err(CaptureError::invalid_operation(format!(
                    "{table}: a primary key column without a name"
                ))),
            })
            .collect()
    }

    fn changes(&self, q: &CtQuery, ctx: &Ctx) -> Result<Vec<CtChange>> {
        let select = SourceQuery {
            exclude_columns: (!q.exclude_columns.is_empty()).then(|| q.exclude_columns.clone()),
            bytes_columns: (!q.bytes_columns.is_empty()).then(|| q.bytes_columns.clone()),
            ..SourceQuery::new(&q.table)
        };
        let (columns, bytes) = self.source.ct_columns(&select, ctx)?;
        let sql = changes_sql(
            &q.table,
            &q.key_columns,
            &columns,
            &bytes,
            q.limit.is_some(),
        )?;
        let mut params = vec![Param::new("@after", q.after), Param::new("@upto", q.upto)];
        if let Some(n) = q.limit {
            let n = i64::try_from(n)
                .map_err(|_| CaptureError::argument(format!("{}: page of {n} changes", q.table)))?;
            params.push(Param::new("@n", n));
        }
        let isolation = self.isolation(ctx)?;
        let rows = self
            .source
            .ct_rows(&sql, &params, isolation, Some(&q.table), ctx)?;
        rows.into_iter()
            .map(|r| parse_change(r, &q.key_columns))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn the_changes_statement_joins_on_the_key_and_bounds_the_version() {
        let sql = changes_sql(
            "TmpTrn",
            &s(&["CheckNo", "TrnSeq"]),
            &s(&["CheckNo", "TrnSeq", "IName"]),
            &s(&["IName"]),
            false,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT CT.SYS_CHANGE_VERSION AS [__ct_ver], CT.SYS_CHANGE_OPERATION AS [__ct_op], \
             CASE WHEN T.[CheckNo] IS NULL THEN 0 ELSE 1 END AS [__ct_found], \
             CT.[CheckNo] AS [__ct_k0], CT.[TrnSeq] AS [__ct_k1], T.[CheckNo], T.[TrnSeq], \
             CONVERT(varbinary(max), T.[IName]) AS [IName] \
             FROM CHANGETABLE(CHANGES dbo.[TmpTrn], @after) AS CT \
             LEFT JOIN dbo.[TmpTrn] AS T ON T.[CheckNo] = CT.[CheckNo] AND T.[TrnSeq] = CT.[TrnSeq] \
             WHERE CT.SYS_CHANGE_VERSION <= @upto \
             ORDER BY CT.SYS_CHANGE_VERSION, CT.[CheckNo], CT.[TrnSeq]"
        );
        assert!(!sql.contains("NOLOCK"));
    }

    #[test]
    fn a_paged_changes_statement_reads_the_first_n_in_version_order() {
        let sql = changes_sql("Invoice", &s(&["InvNo"]), &s(&["InvNo"]), &[], true).unwrap();
        assert!(
            sql.starts_with("SELECT TOP (@n) CT.SYS_CHANGE_VERSION AS [__ct_ver], "),
            "{sql}"
        );
        assert!(
            sql.ends_with("ORDER BY CT.SYS_CHANGE_VERSION, CT.[InvNo]"),
            "{sql}"
        );
    }

    #[test]
    fn unsafe_names_and_a_missing_key_are_refused() {
        assert!(changes_sql("T; DROP", &s(&["K"]), &s(&["K"]), &[], true).is_err());
        assert!(changes_sql("T", &s(&["K]"]), &s(&["K"]), &[], false).is_err());
        assert!(changes_sql("T", &s(&["K"]), &s(&["a b"]), &[], false).is_err());
        assert!(changes_sql("T", &[], &s(&["K"]), &[], true).is_err());
        assert!(SqlCtPort::named("x'y").is_err());
    }

    fn raw(op: &str, found: i32) -> VendorRow {
        let mut r = VendorRow::new();
        r.insert("__ct_ver", RawValue::I64(7));
        r.insert("__ct_op", RawValue::from(op));
        r.insert("__ct_found", RawValue::I32(found));
        r.insert("__ct_k0", RawValue::I32(5));
        r.insert(
            "CheckNo",
            if found == 1 {
                RawValue::I32(5)
            } else {
                RawValue::Null
            },
        );
        r.insert("SubTotal", RawValue::I32(9));
        r
    }

    #[test]
    fn a_result_row_becomes_a_change() {
        let keys = s(&["CheckNo"]);
        let up = parse_change(raw("U", 1), &keys).unwrap();
        assert_eq!((up.version, up.op), (7, CtOp::Update));
        assert_eq!(
            up.key.get_ignore_case("checkno").unwrap().1,
            &RawValue::I32(5)
        );
        let row = up.row.unwrap();
        assert_eq!(row.len(), 2, "the reader columns are taken off the row");
        assert!(row.get_ignore_case("__ct_ver").is_none());

        let del = parse_change(raw("D", 0), &keys).unwrap();
        assert_eq!(del.op, CtOp::Delete);
        assert!(del.row.is_none());
        assert_eq!(
            del.key.get_ignore_case("CheckNo").unwrap().1,
            &RawValue::I32(5)
        );

        let gone = parse_change(raw("I", 0), &keys).unwrap();
        assert_eq!(gone.op, CtOp::Insert);
        assert!(gone.row.is_none(), "deleted after the range");

        assert!(parse_change(raw("X", 1), &keys).is_err());
        let mut no_ver = raw("I", 1);
        no_ver.remove("__ct_ver");
        assert!(parse_change(no_ver, &keys).is_err());
    }
}
