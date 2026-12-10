//! `parity-oracle snapshot`: every user table (or a named list) of one database, read with
//! `SELECT` only, rows in key order, one JSON-lines file per table plus `manifest.json`
//! (columns, key, row count and the SHA-256 of the file, the `shadow_manifest` way: lowercase
//! hex over the UTF-8 lines joined by `\n`).

use std::fmt::Write as _;
use std::path::Path;

use dl_hash::{Digest, Sha256};
use dl_json::{Map, Value};
use dl_tds::{Client, Config, Param};

use crate::error::Error;
use crate::model::{Column, Snapshot, Table};
use crate::value::from_sql;

/// Numbers keep their exact source text (money never goes through `f64`).
pub(crate) const RAW: dl_json::ParseOptions = dl_json::ParseOptions {
    max_depth: 128,
    keep_raw_numbers: true,
};

/// Manifest format tag.
pub const FORMAT: &str = "dl-parity-oracle/1";

/// `[name]` with `]` doubled.
pub fn quote(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// `schema.table` (default schema `dbo`) split in two.
pub fn split_name(name: &str) -> (String, String) {
    match name.trim().split_once('.') {
        Some((s, t)) => (s.trim().to_owned(), t.trim().to_owned()),
        None => ("dbo".to_owned(), name.trim().to_owned()),
    }
}

/// The `SELECT` that reads a table: every column by name, nothing else.
pub fn select_sql(schema: &str, table: &str, columns: &[Column]) -> String {
    let cols: Vec<String> = columns.iter().map(|c| quote(&c.name)).collect();
    format!(
        "SELECT {} FROM {}.{}",
        cols.join(", "),
        quote(schema),
        quote(table)
    )
}

/// Reads the database `cfg` points at; `tables` limits it to those names.
pub fn take(cfg: &Config, tables: Option<&[String]>) -> Result<Snapshot, Error> {
    let mut c = Client::connect(cfg)?;
    let out = read_all(&mut c, tables);
    c.close();
    out
}

fn read_all(c: &mut Client, tables: Option<&[String]>) -> Result<Snapshot, Error> {
    let db: String = c.query("SELECT DB_NAME()", &[])?.rows()[0].get(0)?;
    let names: Vec<(String, String)> = match tables {
        Some(list) => list.iter().map(|n| split_name(n)).collect(),
        None => c
            .query(
                "SELECT s.name, t.name FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 WHERE t.is_ms_shipped = 0 ORDER BY s.name, t.name",
                &[],
            )?
            .rows()
            .iter()
            .map(|r| Ok((r.get(0)?, r.get(1)?)))
            .collect::<Result<_, dl_tds::Error>>()?,
    };
    let mut snap = Snapshot {
        database: db,
        ..Snapshot::default()
    };
    for (schema, table) in names {
        snap.insert(read_table(c, &schema, &table)?);
    }
    Ok(snap)
}

fn read_table(c: &mut Client, schema: &str, table: &str) -> Result<Table, Error> {
    let id = format!("{}.{}", quote(schema), quote(table));
    let cols = c.query(
        "SELECT c.name, TYPE_NAME(c.user_type_id) FROM sys.columns c \
         WHERE c.object_id = OBJECT_ID(@t, 'U') ORDER BY c.column_id",
        &[Param::new("t", id.clone())],
    )?;
    let columns: Vec<Column> = cols
        .rows()
        .iter()
        .map(|r| {
            let ty: Option<String> = r.get(1)?;
            Ok(Column {
                name: r.get(0)?,
                sql_type: ty.unwrap_or_default(),
            })
        })
        .collect::<Result<_, dl_tds::Error>>()?;
    if columns.is_empty() {
        return Err(Error::new(format!("table {schema}.{table} not found")));
    }
    let key: Vec<String> = c
        .query(
            "SELECT c.name FROM sys.indexes i \
             JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
             WHERE i.object_id = OBJECT_ID(@t, 'U') AND i.is_primary_key = 1 ORDER BY ic.key_ordinal",
            &[Param::new("t", id)],
        )?
        .rows()
        .iter()
        .map(|r| r.get(0))
        .collect::<Result<_, dl_tds::Error>>()?;
    let data = c.query(&select_sql(schema, table, &columns), &[])?;
    let rows = data
        .rows()
        .iter()
        .map(|r| r.values().iter().map(from_sql).collect())
        .collect();
    Ok(Table {
        name: format!("{schema}.{table}"),
        columns,
        key,
        rows,
    })
}

/// The file name of a table: characters outside `[A-Za-z0-9._-]` become `_`.
pub fn file_name(table: &str) -> String {
    let safe: String = table
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}.jsonl")
}

/// The JSON-lines text of a table: one object per row, columns in order.
pub fn jsonl(t: &Table) -> String {
    let mut out = String::new();
    for row in &t.rows {
        let mut m = Map::new();
        for (c, v) in t.columns.iter().zip(row) {
            m.insert(c.name.clone(), v.clone());
        }
        dl_json::write_to(&Value::Object(m), &mut out);
        out.push('\n');
    }
    out
}

/// Lowercase hex SHA-256 of `text`.
pub fn sha256_hex(text: &str) -> String {
    sha256_bytes(text.as_bytes())
}

/// Lower-case hex SHA-256 of `data`.
pub(crate) fn sha256_bytes(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    let mut s = String::with_capacity(64);
    for b in d.as_ref() {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Writes `snap` into `dir` (created): one `.jsonl` per table and `manifest.json`.
pub fn write(snap: &Snapshot, dir: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(dir)?;
    let mut files = std::collections::HashSet::new();
    let mut tables = Vec::new();
    for t in snap.tables.values() {
        let file = file_name(&t.name);
        if !files.insert(file.to_ascii_lowercase()) {
            return Err(Error::new(format!("two tables share the file name {file}")));
        }
        let text = jsonl(t);
        std::fs::write(dir.join(&file), &text)?;
        let mut m = Map::new();
        m.insert("table", t.name.clone());
        m.insert("file", file);
        let cols: Vec<Value> = t
            .columns
            .iter()
            .map(|c| {
                let mut cm = Map::new();
                cm.insert("name", c.name.clone());
                cm.insert("type", c.sql_type.clone());
                Value::Object(cm)
            })
            .collect();
        m.insert("columns", Value::Array(cols));
        m.insert(
            "key",
            Value::Array(t.key.iter().map(|k| Value::from(k.clone())).collect()),
        );
        m.insert("rows", t.rows.len() as u64);
        m.insert("sha256", sha256_hex(&text));
        tables.push(Value::Object(m));
    }
    let mut root = Map::new();
    root.insert("format", FORMAT);
    root.insert("database", snap.database.clone());
    root.insert("tables", Value::Array(tables));
    std::fs::write(
        dir.join("manifest.json"),
        dl_json::to_string_pretty(&Value::Object(root)),
    )?;
    Ok(())
}

pub(crate) fn field<'a>(v: &'a Value, k: &str, at: &str) -> Result<&'a Value, Error> {
    v.get(k)
        .ok_or_else(|| Error::new(format!("{at}: manifest entry lacks '{k}'")))
}

pub(crate) fn text(v: &Value, k: &str, at: &str) -> Result<String, Error> {
    field(v, k, at)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::new(format!("{at}: '{k}' is not text")))
}

/// Reads a snapshot directory back, checking each file's row count and SHA-256.
pub fn load(dir: &Path) -> Result<Snapshot, Error> {
    let at = dir.display().to_string();
    let manifest = std::fs::read_to_string(dir.join("manifest.json"))
        .map_err(|e| Error::new(format!("{at}/manifest.json: {e}")))?;
    let root = dl_json::parse(&manifest)?;
    if root.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(Error::new(format!("{at}: not a {FORMAT} snapshot")));
    }
    let mut snap = Snapshot {
        database: root
            .get("database")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        ..Snapshot::default()
    };
    let list = field(&root, "tables", &at)?
        .as_array()
        .ok_or_else(|| Error::new(format!("{at}: tables is not an array")))?;
    for e in list {
        let name = text(e, "table", &at)?;
        let file = text(e, "file", &at)?;
        if file.contains('/') || file.contains('\\') || file.contains("..") {
            return Err(Error::new(format!("{at}: bad file name {file}")));
        }
        let columns = field(e, "columns", &at)?
            .as_array()
            .ok_or_else(|| Error::new(format!("{at} {name}: columns is not an array")))?
            .iter()
            .map(|c| Ok(Column::new(&text(c, "name", &at)?, &text(c, "type", &at)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        let key = field(e, "key", &at)?
            .as_array()
            .ok_or_else(|| Error::new(format!("{at} {name}: key is not an array")))?
            .iter()
            .filter_map(|k| k.as_str().map(str::to_owned))
            .collect();
        let body = std::fs::read_to_string(dir.join(&file))
            .map_err(|e| Error::new(format!("{at}/{file}: {e}")))?;
        if sha256_hex(&body) != text(e, "sha256", &at)? {
            return Err(Error::new(format!(
                "{at}/{file}: SHA-256 does not match the manifest"
            )));
        }
        let mut rows = Vec::new();
        for (i, line) in body.lines().enumerate() {
            let v = dl_json::parse_with(line, RAW)
                .map_err(|err| Error::new(format!("{at}/{file} line {}: {err}", i + 1)))?;
            let obj = v
                .as_object()
                .ok_or_else(|| Error::new(format!("{at}/{file} line {}: not an object", i + 1)))?;
            rows.push(
                columns
                    .iter()
                    .map(|c| obj.get(&c.name).cloned().unwrap_or(Value::Null))
                    .collect(),
            );
        }
        let count = field(e, "rows", &at)?.as_u64();
        if count != Some(rows.len() as u64) {
            return Err(Error::new(format!(
                "{at}/{file}: row count does not match the manifest"
            )));
        }
        snap.insert(Table {
            name,
            columns,
            key,
            rows,
        });
    }
    Ok(snap)
}
