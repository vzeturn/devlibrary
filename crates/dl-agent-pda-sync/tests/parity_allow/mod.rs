//! Column-level allowlist of the POS WIN replay (`scenarios/known-diffs.txt`, RT-2195).
//! A line allows named columns of changed rows, or one pinned missing / extra row, in named
//! phases. Anything else is a violation, so a money column cannot drift inside a listed table.

use dl_parity_oracle::TableDiff;
use dl_parity_oracle::diff::RowDiff;
use dl_parity_oracle::value::show;

/// What one line of the allowlist lets differ.
enum What {
    /// Columns of rows both sides have.
    Changed(Vec<String>),
    /// One row only POS WIN (A) writes, found by its `column=value` pins.
    Missing(Vec<(String, String)>),
    /// One row only the agent (B) writes, found by its `column=value` pins.
    Extra(Vec<(String, String)>),
}

pub struct Allow {
    table: String,
    /// `scenario/phase`; either side may be `*`.
    phases: Vec<String>,
    what: What,
}

/// Lines are `table | phases | changed|missing|extra spec | classification | evidence`.
pub fn parse(text: &str) -> Vec<Allow> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Allow {
    let parts: Vec<&str> = line.splitn(5, " | ").map(str::trim).collect();
    assert!(
        parts.len() == 5 && parts.iter().all(|p| !p.is_empty()),
        "known-diffs.txt: needs table | phases | spec | classification | evidence: {line}"
    );
    let phases: Vec<String> = parts[1].split(',').map(|p| p.trim().to_owned()).collect();
    assert!(
        phases.iter().all(|p| p.split_once('/').is_some()),
        "known-diffs.txt: a phase is scenario/phase: {line}"
    );
    let mut words = parts[2].split_whitespace();
    let kind = words.next().unwrap_or_default();
    let rest: Vec<&str> = words.collect();
    assert!(
        !rest.is_empty(),
        "known-diffs.txt: {kind} names nothing: {line}"
    );
    let pins = || -> Vec<(String, String)> {
        rest.iter()
            .map(|w| {
                let (c, v) = w
                    .split_once('=')
                    .unwrap_or_else(|| panic!("known-diffs.txt: {w} is not column=value: {line}"));
                (c.to_owned(), v.to_owned())
            })
            .collect()
    };
    let what = match kind {
        "changed" => What::Changed(rest.iter().map(|c| (*c).to_owned()).collect()),
        "missing" => What::Missing(pins()),
        "extra" => What::Extra(pins()),
        _ => panic!("known-diffs.txt: unknown kind {kind}: {line}"),
    };
    Allow {
        table: parts[0].to_owned(),
        phases,
        what,
    }
}

fn in_phase(patterns: &[String], phase: &str) -> bool {
    let (scenario, step) = phase.split_once('/').unwrap_or((phase, ""));
    patterns.iter().any(|p| {
        p.split_once('/')
            .is_some_and(|(s, t)| (s == "*" || s == scenario) && (t == "*" || t == step))
    })
}

fn pinned(row: &RowDiff, pins: &[(String, String)]) -> bool {
    pins.iter().all(|(c, v)| {
        row.row
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case(c) && show(value) == *v)
    })
}

/// Every difference of `td` that no line allows in `phase`. A row line allows one row.
pub fn violations(allow: &[Allow], phase: &str, td: &TableDiff) -> Vec<String> {
    let table = dl_parity_oracle::model::bare(&td.table);
    let here: Vec<&Allow> = allow
        .iter()
        .filter(|a| a.table.eq_ignore_ascii_case(table) && in_phase(&a.phases, phase))
        .collect();
    let mut out = Vec::new();
    if td.in_a != td.in_b {
        out.push(format!("{phase}:{table}: table on one side only"));
    }
    for c in &td.columns_only_a {
        out.push(format!("{phase}:{table}: column {c} only in A"));
    }
    for c in &td.columns_only_b {
        out.push(format!("{phase}:{table}: column {c} only in B"));
    }
    for row in &td.changed {
        for d in &row.columns {
            let ok = here.iter().any(|a| {
                matches!(&a.what, What::Changed(cols)
                    if cols.iter().any(|c| c.eq_ignore_ascii_case(&d.column)))
            });
            if !ok {
                out.push(format!(
                    "{phase}:{table}[{}]: {} {} -> {}",
                    row.key,
                    d.column,
                    show(&d.a),
                    show(&d.b)
                ));
            }
        }
    }
    for (side, rows) in [("missing", &td.missing), ("extra", &td.extra)] {
        let mut free: Vec<&[(String, String)]> = here
            .iter()
            .filter_map(|a| match &a.what {
                What::Missing(p) if side == "missing" => Some(p.as_slice()),
                What::Extra(p) if side == "extra" => Some(p.as_slice()),
                _ => None,
            })
            .collect();
        for row in rows {
            if let Some(i) = free.iter().position(|p| pinned(row, p)) {
                free.remove(i);
                continue;
            }
            let values: Vec<String> = row
                .row
                .iter()
                .map(|(c, v)| format!("{c}={}", show(v)))
                .collect();
            out.push(format!(
                "{phase}:{table}[{}]: {side} row {}",
                row.key,
                values.join(" ")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests;
