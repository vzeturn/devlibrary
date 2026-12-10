//! `pg-import`: a PDA Order tenant export (pda-order ADR 0037) as an oracle snapshot.
//! File conversion only, no Postgres client.
//!
//! The export is a directory with `manifest.json` (written last, so a missing one means an
//! unfinished export) and one gzipped NDJSON file per `schema.table`, each line the
//! `to_jsonb` text of a row. Every file is checked against its SHA-256 and row count.
//!
//! The export names no primary key, so the tables have none: `diff` matches rows on the
//! columns both sides have, and a changed cell reads as one `missing` plus one `extra` row.

use std::collections::BTreeSet;
use std::path::Path;

use dl_json::Value;

use crate::error::Error;
use crate::model::{Column, Snapshot, Table};
use crate::snapshot::{RAW, field, sha256_bytes, text};

/// Largest unpacked size of one table file.
const MAX_TABLE_BYTES: usize = 1 << 30;

/// The column type recorded for imported columns.
const SQL_TYPE: &str = "jsonb";

/// Reads the export in `dir`. The snapshot's database name is the tenant slug.
pub fn load_export(dir: &Path) -> Result<Snapshot, Error> {
    let at = dir.display().to_string();
    let manifest = std::fs::read_to_string(dir.join("manifest.json"))
        .map_err(|e| Error::new(format!("{at}/manifest.json: {e}")))?;
    let root =
        dl_json::parse(&manifest).map_err(|e| Error::new(format!("{at}/manifest.json: {e}")))?;
    let list = field(&root, "tables", &at)?
        .as_array()
        .ok_or_else(|| Error::new(format!("{at}: tables is not an array")))?;
    if list.is_empty() {
        return Err(Error::new(format!("{at}: the export lists no tables")));
    }
    let mut snap = Snapshot {
        database: text(&root, "slug", &at)?,
        ..Snapshot::default()
    };
    for entry in list {
        let table = load_table(dir, entry, &at)?;
        if snap.tables.contains_key(&table.name) {
            return Err(Error::new(format!(
                "{at}: table {} listed twice",
                table.name
            )));
        }
        snap.insert(table);
    }
    Ok(snap)
}

fn load_table(dir: &Path, entry: &Value, at: &str) -> Result<Table, Error> {
    let name = text(entry, "table", at)?;
    let file = text(entry, "file", at)?;
    // Both names become paths (the table name in the snapshot written later).
    for n in [&name, &file] {
        if n.contains('/') || n.contains('\\') || n.contains("..") {
            return Err(Error::new(format!("{at}: bad file name {n}")));
        }
    }
    let expected = field(entry, "rows", at)?
        .as_u64()
        .ok_or_else(|| Error::new(format!("{at}: 'rows' of {name} is not a count")))?;
    let packed =
        std::fs::read(dir.join(&file)).map_err(|e| Error::new(format!("{at}/{file}: {e}")))?;
    if !sha256_bytes(&packed).eq_ignore_ascii_case(&text(entry, "sha256", at)?) {
        return Err(Error::new(format!(
            "{at}/{file}: SHA-256 does not match the manifest"
        )));
    }
    let body = dl_flate::gzip::decompress(&packed, MAX_TABLE_BYTES)
        .map_err(|e| Error::new(format!("{at}/{file}: {e}")))?;
    let body = String::from_utf8(body).map_err(|e| Error::new(format!("{at}/{file}: {e}")))?;

    let mut objects = Vec::new();
    for (i, line) in body.lines().enumerate() {
        let v = dl_json::parse_with(line, RAW)
            .map_err(|e| Error::new(format!("{at}/{file} line {}: {e}", i + 1)))?;
        if v.as_object().is_none() {
            return Err(Error::new(format!(
                "{at}/{file} line {}: not an object",
                i + 1
            )));
        }
        objects.push(v);
    }
    if objects.len() as u64 != expected {
        return Err(Error::new(format!(
            "{at}/{file}: {} rows, the manifest says {expected}",
            objects.len()
        )));
    }

    let columns: BTreeSet<&String> = objects
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|o| o.keys())
        .collect();
    let rows = objects
        .iter()
        .map(|o| {
            columns
                .iter()
                .map(|c| o.get(c).cloned().unwrap_or(Value::Null))
                .collect()
        })
        .collect();
    Ok(Table {
        name,
        columns: columns.iter().map(|c| Column::new(c, SQL_TYPE)).collect(),
        key: Vec::new(),
        rows,
    })
}
