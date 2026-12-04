//! [`TipGroupUnit`] on the store (RT-1776 S097). `dbo.TipGroup` is `IClass int NULL`,
//! `TipClass varchar(30) NULL`, `TipRate numeric NULL` (read from a schema-only SMILE_POS copy,
//! no data: whether POS WIN reads `TipRate` as a percent is unverified, so it stays NULL). The
//! group name is written as sent (no TCVN3 encoder in the agent; a name with diacritics may not
//! round-trip on a TCVN3 store). Grants: script 210 (`db_datawriter` on the POS database covers
//! INSERT and DELETE). Rows go in chunks of at most [`CHUNK`] so a statement stays under the 2100
//! parameter limit.

use dl_tds::{Param, ParamValue};

use super::error::Result;
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::tip_group::TipGroupUnit;
use crate::contracts::wire::TipGroupRow;
use crate::util::ctx::Ctx;

/// Rows per INSERT (2 parameters each).
const CHUNK: usize = 500;

/// 1 when the POS database has `dbo.TipGroup`.
pub const TABLE_SQL: &str =
    "SELECT CASE WHEN OBJECT_ID('dbo.TipGroup', 'U') IS NULL THEN 0 ELSE 1 END;";

/// The statement that empties the table.
pub const DELETE_SQL: &str = "DELETE FROM dbo.TipGroup;";

/// The INSERT of `rows` rows: `(@C0, @N0, NULL), (@C1, @N1, NULL), ...`.
pub fn insert_statement(rows: usize) -> String {
    let values: Vec<String> = (0..rows).map(|i| format!("(@C{i}, @N{i}, NULL)")).collect();
    format!(
        "INSERT INTO dbo.TipGroup (IClass, TipClass, TipRate) VALUES {};",
        values.join(", ")
    )
}

/// The parameters of [`insert_statement`] for `rows`.
pub fn insert_parameters(rows: &[TipGroupRow]) -> Vec<Param> {
    let mut out = Vec::with_capacity(rows.len() * 2);
    for (i, r) in rows.iter().enumerate() {
        out.push(Param::new(&format!("C{i}"), r.item_class));
        out.push(Param::new(
            &format!("N{i}"),
            ParamValue::VarChar(Some(r.tip_class.trim().to_owned())),
        ));
    }
    out
}

impl TipGroupUnit for SqlSiteCommandUnit<'_> {
    fn tip_group_table_exists(&mut self, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(self.c, TABLE_SQL, &[], ctx)?;
        Ok(sql::scalar(&r).map(sql::to_i32).transpose()? == Some(1))
    }

    fn replace_tip_groups(&mut self, rows: &[TipGroupRow], ctx: &Ctx) -> Result<u64> {
        sql::execute(self.c, DELETE_SQL, &[], ctx)?;
        let mut written = 0;
        for chunk in rows.chunks(CHUNK) {
            written += sql::execute(
                self.c,
                &insert_statement(chunk.len()),
                &insert_parameters(chunk),
                ctx,
            )?;
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_insert_is_parameterized_and_leaves_tip_rate_null() {
        let s = insert_statement(2);
        assert_eq!(
            s,
            "INSERT INTO dbo.TipGroup (IClass, TipClass, TipRate) VALUES (@C0, @N0, NULL), (@C1, @N1, NULL);"
        );
        let rows = vec![
            TipGroupRow {
                item_class: 3,
                tip_class: " Bar ".into(),
            },
            TipGroupRow {
                item_class: 4,
                tip_class: "Kitchen".into(),
            },
        ];
        let names: Vec<_> = insert_parameters(&rows)
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        assert_eq!(names, ["C0", "N0", "C1", "N1"]);
        assert!(!s.contains("Bar"));
    }

    #[test]
    fn a_chunk_stays_under_the_parameter_limit() {
        const { assert!(CHUNK * 2 < 2100) };
        assert!(DELETE_SQL.starts_with("DELETE FROM dbo.TipGroup"));
    }
}
