//! Column grants fitted to the POS database at hand (RT-2329).
//!
//! The grant scripts name the vendor columns `pda_sync` may update
//! (`GRANT UPDATE ON OBJECT::dbo.T (a, b) TO [pda_sync]`). A SMILE build that lacks one of
//! them failed the whole step with error 4615 ("Invalid column name"), so `pda-enroll`
//! stopped at An Lâm Ninh Vân Bay although its SQL login had every right it needed. Before a
//! step runs, [`fit`] drops from each column list the columns the database does not have, and
//! turns a grant left with no column into a no-op. A command that writes such a column is then
//! refused at run time on that one site instead of the whole setup failing.
//!
//! Only the grants of the POS database itself are fitted: the part of a script after its first
//! `USE ` (the scripts that grant in the Front Office, BO or AR database switch with it) and a
//! table the POS database does not hold are left as written.

use super::admin::SqlAdmin;
use super::error::Result;
use super::models::SqlInstance;
use crate::reporting::log::{Logger, Value};
use crate::util::ctx::Ctx;
use std::collections::{HashMap, HashSet};

/// Every `dbo` table and column of the current database, one `table<TAB>column` per row.
pub const DBO_COLUMNS_SQL: &str = "SELECT t.name + NCHAR(9) + c.name FROM sys.columns c JOIN sys.tables t ON t.object_id = c.object_id WHERE t.schema_id = SCHEMA_ID(N'dbo')";

/// What replaces a grant whose columns are all missing (valid wherever a statement is).
pub const NO_OP: &str = "SET NOCOUNT ON;";

const MARK: &str = "ON OBJECT::dbo.";

/// The `dbo` columns of a database, by table (names compared ignoring case).
#[derive(Debug, Default, Clone)]
pub struct DboColumns(HashMap<String, HashSet<String>>);

impl DboColumns {
    /// From the rows of [`DBO_COLUMNS_SQL`].
    pub fn from_rows<I: IntoIterator<Item = String>>(rows: I) -> DboColumns {
        let mut map: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows {
            if let Some((t, c)) = row.split_once('\t') {
                map.entry(t.to_ascii_lowercase())
                    .or_default()
                    .insert(c.to_ascii_lowercase());
            }
        }
        DboColumns(map)
    }

    fn of(&self, table: &str) -> Option<&HashSet<String>> {
        self.0.get(&table.to_ascii_lowercase())
    }
}

/// A script fitted to a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fitted {
    /// The script to run.
    pub script: String,
    /// The `Table.Column` grants left out, in script order.
    pub dropped: Vec<String>,
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `script` with every POS column grant limited to the columns `columns` holds.
pub fn fit(script: &str, columns: &DboColumns) -> Fitted {
    let scope = script.find("USE ").unwrap_or(script.len());
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut dropped = Vec::new();
    let mut from = 0;
    while let Some(at) = script[from..scope].find(MARK).map(|i| i + from) {
        from = at + MARK.len();
        let rest = &script[from..scope];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let table = &rest[..end];
        let after = &rest[end..];
        let Some(list) = after.trim_start().strip_prefix('(') else {
            continue;
        };
        let Some(close) = list.find(')') else {
            continue;
        };
        let cols: Vec<&str> = list[..close].split(',').map(str::trim).collect();
        if !is_ident(table) || !cols.iter().all(|c| is_ident(c)) {
            continue;
        }
        let Some(have) = columns.of(table) else {
            continue;
        };
        let (keep, gone): (Vec<&str>, Vec<&str>) = cols
            .iter()
            .partition(|c| have.contains(&c.to_ascii_lowercase()));
        if gone.is_empty() {
            continue;
        }
        dropped.extend(gone.iter().map(|c| format!("{table}.{c}")));
        let open = from + end + (after.len() - after.trim_start().len()) + 1;
        if keep.is_empty() {
            // The whole statement: from its GRANT to its semicolon.
            let Some(start) = script[..at].rfind("GRANT ") else {
                continue;
            };
            let Some(semi) = script[open + close..scope].find(';') else {
                continue;
            };
            edits.push((start, open + close + semi + 1, NO_OP.to_owned()));
        } else {
            edits.push((open, open + close, keep.join(", ")));
        }
        from = open + close;
    }
    let mut out = script.to_owned();
    for (start, end, text) in edits.into_iter().rev() {
        out.replace_range(start..end, &text);
    }
    Fitted {
        script: out,
        dropped,
    }
}

/// `script` fitted to the columns of `db`, read once per run into `columns` (`Some(None)`:
/// the administrator cannot tell, the script runs as written). Each grant left out is logged.
///
/// # Errors
/// The column read's failure.
pub fn fit_step(
    admin: &dyn SqlAdmin,
    log: &Logger,
    instance: &SqlInstance,
    db: &str,
    script: String,
    columns: &mut Option<Option<DboColumns>>,
    ctx: &Ctx,
) -> Result<String> {
    if columns.is_none() {
        *columns = Some(admin.dbo_columns(instance, db, ctx)?);
    }
    let Some(Some(have)) = columns.as_ref() else {
        return Ok(script);
    };
    let fitted = fit(&script, have);
    for gone in &fitted.dropped {
        log.warn(
            "Column {Column} is missing in {Database}; its grant is left out",
            &[Value::from(gone.as_str()), Value::from(db)],
        );
    }
    Ok(fitted.script)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(rows: &[(&str, &str)]) -> DboColumns {
        DboColumns::from_rows(rows.iter().map(|(t, c)| format!("{t}\t{c}")))
    }

    #[test]
    fn a_missing_column_leaves_the_list_and_the_others_stay() {
        let s = "GRANT UPDATE ON OBJECT::dbo.tmpTrn (Rsv2, DscRef) TO [pda_sync];\nGRANT DELETE ON OBJECT::dbo.tmpTrn TO [pda_sync];";
        let f = fit(s, &cols(&[("tmpTrn", "Rsv2"), ("tmpTrn", "CheckNo")]));
        assert_eq!(
            f.script,
            "GRANT UPDATE ON OBJECT::dbo.tmpTrn (Rsv2) TO [pda_sync];\nGRANT DELETE ON OBJECT::dbo.tmpTrn TO [pda_sync];"
        );
        assert_eq!(f.dropped, vec!["tmpTrn.DscRef".to_owned()]);
    }

    #[test]
    fn a_grant_left_without_columns_becomes_a_no_op_inside_dynamic_sql_too() {
        let s = "IF COL_LENGTH(N'dbo.TaxClassDef', N'PostAccLink') IS NOT NULL\n    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.X TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.TaxClassDef (PreAccLink, MidAccLink) TO [pda_sync];';";
        let f = fit(s, &cols(&[("TaxClassDef", "PostAccLink"), ("X", "A")]));
        assert_eq!(
            f.script,
            "IF COL_LENGTH(N'dbo.TaxClassDef', N'PostAccLink') IS NOT NULL\n    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.X TO [pda_sync]; SET NOCOUNT ON;';"
        );
        assert_eq!(
            f.dropped,
            vec!["TaxClassDef.PreAccLink", "TaxClassDef.MidAccLink"]
        );
    }

    #[test]
    fn names_compare_ignoring_case_and_a_complete_schema_changes_nothing() {
        let s = "GRANT UPDATE ON OBJECT::dbo.tmpTrnInfo (PToOrder, Void) TO [pda_sync];";
        let f = fit(
            s,
            &cols(&[("TMPTRNINFO", "ptoorder"), ("tmptrninfo", "VOID")]),
        );
        assert_eq!(f.script, s);
        assert!(f.dropped.is_empty());
    }

    #[test]
    fn an_unknown_table_and_another_database_are_left_as_written() {
        let s = "GRANT UPDATE ON OBJECT::dbo.Gone (A) TO [pda_sync];\nDECLARE @sql nvarchar(max) = N'USE ' + QUOTENAME(@fo) + N'; GRANT UPDATE ON OBJECT::dbo.FolioTransaction (FolioBalanceCode) TO [pda_sync];';";
        let f = fit(s, &cols(&[("FolioTransaction", "Other")]));
        assert_eq!(f.script, s);
        assert!(f.dropped.is_empty());
    }

    #[test]
    fn the_shipped_scripts_fit_a_schema_without_the_newer_columns() {
        let scripts = [
            include_str!("../../assets/sql/070_order_grants.sql"),
            include_str!("../../assets/sql/110_master_grants.sql"),
        ];
        // Every column the two scripts name, except DscRef and MidAccLink.
        let mut rows = Vec::new();
        for s in scripts {
            let mut rest = s;
            while let Some(at) = rest.find(MARK) {
                rest = &rest[at + MARK.len()..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let table = &rest[..end];
                rows.push(format!("{table}\tId"));
                if let Some(list) = rest[end..].trim_start().strip_prefix('(') {
                    let close = list.find(')').unwrap();
                    for c in list[..close].split(',').map(str::trim) {
                        if c != "DscRef" && c != "MidAccLink" {
                            rows.push(format!("{table}\t{c}"));
                        }
                    }
                }
            }
        }
        let have = DboColumns::from_rows(rows);
        let f070 = fit(scripts[0], &have);
        assert_eq!(f070.dropped, vec!["tmpTrn.DscRef"]);
        assert!(
            f070.script
                .contains("GRANT UPDATE ON OBJECT::dbo.tmpTrn (Rsv2) TO [pda_sync];")
        );
        let f110 = fit(scripts[1], &have);
        assert_eq!(f110.dropped.len(), 5, "{:?}", f110.dropped);
        assert!(!f110.script.contains("MidAccLink"));
        assert!(f110.script.contains(
            "GRANT UPDATE ON OBJECT::dbo.CCardDef (PreAccLink, PostAccLink) TO [pda_sync];"
        ));
        // Nothing else moved: the same statements, in the same order.
        assert_eq!(
            f110.script.matches("GRANT ").count(),
            scripts[1].matches("GRANT ").count()
        );
    }
}
