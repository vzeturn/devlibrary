//! The diff of two snapshots: tables, then rows by key, then columns, after the rules.
//!
//! A is the reference (POS WIN), B the branch under test (the agent verb): a row of A that
//! B lacks is `missing`, a row only B has is `extra`, a row both have with other values is
//! `changed` (each differing column listed).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use dl_json::Value;

use crate::error::Error;
use crate::model::{Snapshot, Table};
use crate::rules::{Rule, Rules};
use crate::value::{as_decimal, canon, decimal, show};

/// One differing column of a changed row.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDiff {
    /// Column name (as A spells it).
    pub column: String,
    /// Value in A (after the rules).
    pub a: Value,
    /// Value in B (after the rules).
    pub b: Value,
}

/// A row only one side has.
#[derive(Debug, Clone, PartialEq)]
pub struct RowDiff {
    /// `Col=value, ...` of the key (a `#n` suffix for the n-th duplicate).
    pub key: String,
    /// The row's columns and values (after the rules).
    pub row: Vec<(String, Value)>,
}

/// A row both sides have with different values.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    /// `Col=value, ...` of the key.
    pub key: String,
    /// The columns that differ.
    pub columns: Vec<ColumnDiff>,
}

/// The outcome for one table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableDiff {
    /// `schema.table`.
    pub table: String,
    /// The table exists in A.
    pub in_a: bool,
    /// The table exists in B.
    pub in_b: bool,
    /// Rows in A.
    pub rows_a: usize,
    /// Rows in B.
    pub rows_b: usize,
    /// Columns only A has (after ignore rules).
    pub columns_only_a: Vec<String>,
    /// Columns only B has (after ignore rules).
    pub columns_only_b: Vec<String>,
    /// Rows of A that B lacks.
    pub missing: Vec<RowDiff>,
    /// Rows only B has.
    pub extra: Vec<RowDiff>,
    /// Rows both have, with different values.
    pub changed: Vec<Changed>,
}

impl TableDiff {
    /// Differences in this table: a table on one side only counts once, each column only
    /// on one side once, each missing, extra or changed row once.
    pub fn differences(&self) -> usize {
        usize::from(!(self.in_a && self.in_b))
            + self.columns_only_a.len()
            + self.columns_only_b.len()
            + self.missing.len()
            + self.extra.len()
            + self.changed.len()
    }
}

/// The diff of two snapshots.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// Database of A.
    pub a: String,
    /// Database of B.
    pub b: String,
    /// Every compared table (ignored tables left out), by name.
    pub tables: Vec<TableDiff>,
    /// Tables the rules left out.
    pub ignored_tables: Vec<String>,
    /// The rules applied, with their reasons.
    pub rules: Vec<Rule>,
}

impl Report {
    /// Total differences (0 = equal).
    pub fn differences(&self) -> usize {
        self.tables.iter().map(TableDiff::differences).sum()
    }

    /// The table `name` (`schema.table` or bare name).
    pub fn table(&self, name: &str) -> Option<&TableDiff> {
        self.tables.iter().find(|t| {
            t.table.eq_ignore_ascii_case(name)
                || crate::model::bare(&t.table).eq_ignore_ascii_case(name)
        })
    }
}

/// Diffs `a` (reference) against `b` under `rules`.
pub fn compare(a: &Snapshot, b: &Snapshot, rules: &Rules) -> Result<Report, Error> {
    let names: BTreeSet<&String> = a.tables.keys().chain(b.tables.keys()).collect();
    let mut ignored = Vec::new();
    let mut kept = Vec::new();
    for n in names {
        if rules.of("ignore_table").any(|r| r.matches_table(n)) {
            ignored.push(n.clone());
        } else {
            kept.push(n.clone());
        }
    }
    let na = normalise(a, &kept, rules);
    let nb = normalise(b, &kept, rules);
    let tables = kept
        .iter()
        .map(|n| table_diff(n, na.get(n), nb.get(n)))
        .collect();
    Ok(Report {
        a: a.database.clone(),
        b: b.database.clone(),
        tables,
        ignored_tables: ignored,
        rules: rules.rules.clone(),
    })
}

/// The kept tables of one side with ignored columns dropped, text trimmed, numbers
/// rounded and identities remapped.
fn normalise(s: &Snapshot, kept: &[String], rules: &Rules) -> BTreeMap<String, Table> {
    let mut out = BTreeMap::new();
    for name in kept {
        let Some(t) = s.tables.get(name) else {
            continue;
        };
        let keep: Vec<usize> = (0..t.columns.len())
            .filter(|&i| {
                !rules
                    .of("ignore_column")
                    .any(|r| r.matches_column(name, &t.columns[i].name))
            })
            .collect();
        let columns: Vec<_> = keep.iter().map(|&i| t.columns[i].clone()).collect();
        let trim: Vec<bool> = columns
            .iter()
            .map(|c| rules.of("trim").any(|r| r.matches_column(name, &c.name)))
            .collect();
        let round: Vec<Option<u32>> = columns
            .iter()
            .map(|c| {
                rules
                    .of("round")
                    .find(|r| r.matches_column(name, &c.name))
                    .map(|r| r.decimals)
            })
            .collect();
        let rows = t
            .rows
            .iter()
            .map(|row| {
                keep.iter()
                    .enumerate()
                    .map(|(j, &i)| cell(&row[i], trim[j], round[j]))
                    .collect()
            })
            .collect();
        let key = t
            .key
            .iter()
            .filter(|k| columns.iter().any(|c| c.name.eq_ignore_ascii_case(k)))
            .cloned()
            .collect();
        let mut nt = Table {
            name: name.clone(),
            columns,
            key,
            rows,
        };
        nt.sort();
        out.insert(name.clone(), nt);
    }
    remap(&mut out, rules);
    out
}

fn cell(v: &Value, trim: bool, round: Option<u32>) -> Value {
    match v {
        Value::String(s) if trim => Value::String(s.trim_end_matches(' ').to_owned()),
        Value::Number(_) => match (round, as_decimal(v)) {
            (Some(dp), Some(d)) => decimal(d.round(dp).normalize()),
            _ => v.clone(),
        },
        _ => v.clone(),
    }
}

/// Replaces each value of a remapped column by `#n`, n = the order in which the value
/// first appears on this side (tables by name, rows in key order), one numbering per
/// column name, so `tmpInvoice.CheckNo` and `tmpTrn.CheckNo` keep pointing at each other.
fn remap(tables: &mut BTreeMap<String, Table>, rules: &Rules) {
    let mut seen: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for (name, t) in tables.iter_mut() {
        let cols: Vec<(usize, String)> = t
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| rules.of("remap").any(|r| r.matches_column(name, &c.name)))
            .map(|(i, c)| (i, c.name.to_ascii_lowercase()))
            .collect();
        if cols.is_empty() {
            continue;
        }
        for row in &mut t.rows {
            for (i, domain) in &cols {
                if row[*i].is_null() {
                    continue;
                }
                let map = seen.entry(domain.clone()).or_default();
                let next = map.len() + 1;
                let n = *map.entry(canon(&row[*i])).or_insert(next);
                row[*i] = Value::String(format!("#{n}"));
            }
        }
    }
}

fn table_diff(name: &str, a: Option<&Table>, b: Option<&Table>) -> TableDiff {
    let mut d = TableDiff {
        table: name.to_owned(),
        in_a: a.is_some(),
        in_b: b.is_some(),
        rows_a: a.map_or(0, |t| t.rows.len()),
        rows_b: b.map_or(0, |t| t.rows.len()),
        ..TableDiff::default()
    };
    let (Some(a), Some(b)) = (a, b) else {
        return d;
    };
    let common: Vec<(usize, usize)> = a
        .columns
        .iter()
        .enumerate()
        .filter_map(|(i, c)| b.index_of(&c.name).map(|j| (i, j)))
        .collect();
    d.columns_only_a = a
        .columns
        .iter()
        .filter(|c| b.index_of(&c.name).is_none())
        .map(|c| c.name.clone())
        .collect();
    d.columns_only_b = b
        .columns
        .iter()
        .filter(|c| a.index_of(&c.name).is_none())
        .map(|c| c.name.clone())
        .collect();
    let key_names = if a.key.is_empty() { &b.key } else { &a.key };
    let mut key: Vec<(usize, usize)> = key_names
        .iter()
        .filter_map(|k| Some((a.index_of(k)?, b.index_of(k)?)))
        .collect();
    if key.is_empty() {
        key = common.clone();
    }
    let ka: Vec<usize> = key.iter().map(|p| p.0).collect();
    let kb: Vec<usize> = key.iter().map(|p| p.1).collect();
    let rows_a = keyed(a, &ka);
    let rows_b = keyed(b, &kb);
    let mut used_b = vec![false; b.rows.len()];
    let index_b: HashMap<&str, usize> = rows_b
        .iter()
        .enumerate()
        .map(|(i, (m, _, _))| (m.as_str(), i))
        .collect();
    for (m, k, ia) in &rows_a {
        let Some(&pos) = index_b.get(m.as_str()) else {
            d.missing.push(row_diff(a, *ia, k));
            continue;
        };
        let ib = rows_b[pos].2;
        used_b[pos] = true;
        let columns: Vec<ColumnDiff> = common
            .iter()
            .filter(|(i, j)| canon(&a.rows[*ia][*i]) != canon(&b.rows[ib][*j]))
            .map(|(i, j)| ColumnDiff {
                column: a.columns[*i].name.clone(),
                a: a.rows[*ia][*i].clone(),
                b: b.rows[ib][*j].clone(),
            })
            .collect();
        if !columns.is_empty() {
            d.changed.push(Changed {
                key: k.clone(),
                columns,
            });
        }
    }
    for (pos, (_, k, ib)) in rows_b.iter().enumerate() {
        if !used_b[pos] {
            d.extra.push(row_diff(b, *ib, k));
        }
    }
    d
}

/// Each row's match key (canonical values, `#n` on the n-th repeat of a key), its
/// display key and its index.
fn keyed(t: &Table, key: &[usize]) -> Vec<(String, String, usize)> {
    let mut count: HashMap<String, usize> = HashMap::new();
    t.rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let m = key
                .iter()
                .map(|&k| canon(&row[k]))
                .collect::<Vec<_>>()
                .join("\u{1f}");
            let shown = key
                .iter()
                .map(|&k| format!("{}={}", t.columns[k].name, show(&row[k])))
                .collect::<Vec<_>>()
                .join(", ");
            let n = count.entry(m.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                (m, shown, i)
            } else {
                (format!("{m}\u{1f}#{n}"), format!("{shown} #{n}"), i)
            }
        })
        .collect()
}

fn row_diff(t: &Table, i: usize, key: &str) -> RowDiff {
    RowDiff {
        key: key.to_owned(),
        row: t
            .columns
            .iter()
            .zip(&t.rows[i])
            .map(|(c, v)| (c.name.clone(), v.clone()))
            .collect(),
    }
}
