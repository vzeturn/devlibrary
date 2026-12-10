//! The in-memory snapshot: tables of rows, each row a JSON value per column.

use std::collections::BTreeMap;

use dl_json::Value;

/// One column of a snapshot table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// Column name as the server spells it.
    pub name: String,
    /// SQL type name (`TYPE_NAME(user_type_id)`), informational.
    pub sql_type: String,
}

impl Column {
    /// A column.
    pub fn new(name: &str, sql_type: &str) -> Column {
        Column {
            name: name.to_owned(),
            sql_type: sql_type.to_owned(),
        }
    }
}

/// One table: columns, primary key (empty = none) and rows in key order.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// `schema.table`.
    pub name: String,
    /// Columns in `column_id` order.
    pub columns: Vec<Column>,
    /// Primary key columns in key order; empty when the table has no primary key.
    pub key: Vec<String>,
    /// Rows, one value per column.
    pub rows: Vec<Vec<Value>>,
}

impl Table {
    /// The index of `column` (case-insensitive).
    pub fn index_of(&self, column: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(column))
    }

    /// Sorts the rows by the key, then by every column (no key: by every column), so the
    /// order never depends on the server.
    pub fn sort(&mut self) {
        let key: Vec<usize> = self.key.iter().filter_map(|k| self.index_of(k)).collect();
        self.rows.sort_by(|a, b| crate::value::cmp_rows(&key, a, b));
    }

    /// The bare table name (after the schema).
    pub fn bare_name(&self) -> &str {
        bare(&self.name)
    }
}

/// The part of `schema.table` after the first dot (the whole name when there is none).
pub fn bare(name: &str) -> &str {
    name.split_once('.').map_or(name, |(_, t)| t)
}

/// A database snapshot: tables by `schema.table`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// The database the snapshot was read from (informational).
    pub database: String,
    /// Tables by name.
    pub tables: BTreeMap<String, Table>,
}

impl Snapshot {
    /// Adds a table (rows sorted).
    pub fn insert(&mut self, mut table: Table) {
        table.sort();
        self.tables.insert(table.name.clone(), table);
    }
}
