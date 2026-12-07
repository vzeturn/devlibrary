//! `report.json` (everything) and `report.md` (a summary for a PR, at most
//! [`MD_ROWS`] rows per list) of a diff.

use std::fmt::Write as _;
use std::path::Path;

use dl_json::{Map, Value};

use crate::diff::{Report, RowDiff, TableDiff};
use crate::error::Error;
use crate::value::show;

/// Rows listed per section of `report.md` (`report.json` lists all).
pub const MD_ROWS: usize = 50;

/// Writes `report.json` and `report.md` into `dir` (created).
pub fn write(r: &Report, dir: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("report.json"), dl_json::to_string_pretty(&json(r)))?;
    std::fs::write(dir.join("report.md"), markdown(r))?;
    Ok(())
}

fn row_json(d: &RowDiff) -> Value {
    let mut row = Map::new();
    for (c, v) in &d.row {
        row.insert(c.clone(), v.clone());
    }
    let mut m = Map::new();
    m.insert("key", d.key.clone());
    m.insert("row", Value::Object(row));
    Value::Object(m)
}

fn strings(v: &[String]) -> Value {
    Value::Array(v.iter().map(|s| Value::from(s.clone())).collect())
}

fn table_json(t: &TableDiff) -> Value {
    let mut m = Map::new();
    m.insert("table", t.table.clone());
    m.insert("in_a", t.in_a);
    m.insert("in_b", t.in_b);
    m.insert("rows_a", t.rows_a as u64);
    m.insert("rows_b", t.rows_b as u64);
    m.insert("differences", t.differences() as u64);
    m.insert("columns_only_a", strings(&t.columns_only_a));
    m.insert("columns_only_b", strings(&t.columns_only_b));
    m.insert(
        "missing",
        Value::Array(t.missing.iter().map(row_json).collect()),
    );
    m.insert(
        "extra",
        Value::Array(t.extra.iter().map(row_json).collect()),
    );
    let changed = t
        .changed
        .iter()
        .map(|c| {
            let cols = c
                .columns
                .iter()
                .map(|d| {
                    let mut x = Map::new();
                    x.insert("column", d.column.clone());
                    x.insert("a", d.a.clone());
                    x.insert("b", d.b.clone());
                    Value::Object(x)
                })
                .collect();
            let mut x = Map::new();
            x.insert("key", c.key.clone());
            x.insert("columns", Value::Array(cols));
            Value::Object(x)
        })
        .collect();
    m.insert("changed", Value::Array(changed));
    Value::Object(m)
}

/// The whole report as JSON.
pub fn json(r: &Report) -> Value {
    let mut m = Map::new();
    m.insert("a", r.a.clone());
    m.insert("b", r.b.clone());
    m.insert("equal", r.differences() == 0);
    m.insert("differences", r.differences() as u64);
    m.insert("tables_compared", r.tables.len() as u64);
    m.insert("ignored_tables", strings(&r.ignored_tables));
    let rules = r
        .rules
        .iter()
        .map(|x| {
            let mut o = Map::new();
            o.insert("kind", x.kind.clone());
            o.insert("match", strings(&x.patterns));
            o.insert("reason", x.reason.clone());
            if x.kind == "round" {
                o.insert("decimals", u64::from(x.decimals));
            }
            Value::Object(o)
        })
        .collect();
    m.insert("rules", Value::Array(rules));
    m.insert(
        "tables",
        Value::Array(r.tables.iter().map(table_json).collect()),
    );
    Value::Object(m)
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// The report as Markdown.
pub fn markdown(r: &Report) -> String {
    let mut s = String::new();
    let n = r.differences();
    let _ = writeln!(s, "# Parity oracle diff\n");
    let _ = writeln!(s, "- A: `{}`\n- B: `{}`", r.a, r.b);
    let _ = writeln!(
        s,
        "- Result: **{}** ({n} difference(s) in {} compared table(s), {} ignored)\n",
        if n == 0 { "equal" } else { "different" },
        r.tables.len(),
        r.ignored_tables.len()
    );
    if !r.rules.is_empty() {
        let _ = writeln!(s, "## Rules\n\n| kind | match | reason |\n|---|---|---|");
        for x in &r.rules {
            let _ = writeln!(
                s,
                "| {} | {} | {} |",
                x.kind,
                cell(&x.patterns.join(", ")),
                cell(&x.reason)
            );
        }
        s.push('\n');
    }
    let differing: Vec<&TableDiff> = r.tables.iter().filter(|t| t.differences() > 0).collect();
    if differing.is_empty() {
        return s;
    }
    let _ = writeln!(
        s,
        "## Tables\n\n| table | rows A | rows B | missing | extra | changed | columns |\n|---|---|---|---|---|---|---|"
    );
    for t in &differing {
        let presence = match (t.in_a, t.in_b) {
            (true, false) => " (only in A)",
            (false, true) => " (only in B)",
            _ => "",
        };
        let _ = writeln!(
            s,
            "| {}{presence} | {} | {} | {} | {} | {} | {} |",
            t.table,
            t.rows_a,
            t.rows_b,
            t.missing.len(),
            t.extra.len(),
            t.changed.len(),
            t.columns_only_a.len() + t.columns_only_b.len()
        );
    }
    for t in differing {
        let _ = writeln!(s, "\n### {}\n", t.table);
        if !t.columns_only_a.is_empty() {
            let _ = writeln!(s, "- columns only in A: {}", t.columns_only_a.join(", "));
        }
        if !t.columns_only_b.is_empty() {
            let _ = writeln!(s, "- columns only in B: {}", t.columns_only_b.join(", "));
        }
        for (label, rows) in [("missing in B", &t.missing), ("extra in B", &t.extra)] {
            for d in rows.iter().take(MD_ROWS) {
                let vals: Vec<String> = d
                    .row
                    .iter()
                    .map(|(c, v)| format!("{c}={}", show(v)))
                    .collect();
                let _ = writeln!(
                    s,
                    "- {label}: `{}`: {}",
                    cell(&d.key),
                    cell(&vals.join(", "))
                );
            }
            if rows.len() > MD_ROWS {
                let _ = writeln!(
                    s,
                    "- ... {} more {label} (see report.json)",
                    rows.len() - MD_ROWS
                );
            }
        }
        for c in t.changed.iter().take(MD_ROWS) {
            let cols: Vec<String> = c
                .columns
                .iter()
                .map(|d| format!("{}: {} -> {}", d.column, show(&d.a), show(&d.b)))
                .collect();
            let _ = writeln!(
                s,
                "- changed `{}`: {}",
                cell(&c.key),
                cell(&cols.join("; "))
            );
        }
        if t.changed.len() > MD_ROWS {
            let _ = writeln!(
                s,
                "- ... {} more changed (see report.json)",
                t.changed.len() - MD_ROWS
            );
        }
    }
    s
}
