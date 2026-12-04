//! RT-2058: the agent links the operating system's SQLite (winsqlite3.dll), which on an older
//! Windows is far below the SQLite the developer machine has. The production SQL must stay valid
//! on SQLite 3.7.15 (the floor of `dl-sqlite`). Two failures so far: `INSERT ... ON CONFLICT`
//! (3.24) gave `near "ON": syntax error` and crash-looped pda-sync; `WITHOUT ROWID` (3.8.2)
//! would be the next one. This test scans every production source file that talks to SQLite for
//! the syntax added after 3.7.15, so a new statement cannot bring it back unseen.

use std::fs;
use std::path::{Path, PathBuf};

/// (needle, what it needs). Matched case-insensitively against code lines of SQLite-facing
/// production files; a needle is a literal substring of the upper-cased line.
const ABOVE_FLOOR: &[(&str, &str)] = &[
    ("ON CONFLICT", "upsert, SQLite 3.24"),
    ("RETURNING", "RETURNING clause, 3.35"),
    ("WITHOUT ROWID", "3.8.2"),
    ("GENERATED ALWAYS", "generated columns, 3.31"),
    (
        " AS (",
        "generated column / CTE with a column list, 3.8.3 and later",
    ),
    ("WITH RECURSIVE", "common table expressions, 3.8.3"),
    ("\"WITH ", "common table expression, 3.8.3"),
    (") STRICT", "STRICT tables, 3.37"),
    (" OVER (", "window functions, 3.25"),
    (" OVER(", "window functions, 3.25"),
    ("NULLS FIRST", "3.30"),
    ("NULLS LAST", "3.30"),
    ("JSON_", "JSON1, 3.9 (and only when compiled in)"),
    ("->>", "JSON operators, 3.38"),
    ("DROP COLUMN", "3.35"),
    ("RENAME COLUMN", "3.25"),
    (" FILTER (", "aggregate FILTER, 3.30"),
    ("MATERIALIZED", "3.35"),
    ("IIF(", "3.32"),
    ("UNIXEPOCH", "3.38"),
    ("ROW_NUMBER", "window functions, 3.25"),
    ("UPDATE FROM", "UPDATE ... FROM, 3.33"),
    ("IS NOT DISTINCT", "3.39"),
    ("IS DISTINCT", "3.39"),
    (
        "ALTER TABLE",
        "keep migrations out of SQLite schema scripts unless checked on 3.7.15",
    ),
    ("CREATE VIEW", "not used, check on 3.7.15 first"),
    ("CREATE TRIGGER", "not used, check on 3.7.15 first"),
    ("PRAGMA ", "only the pragmas below"),
];

/// Pragmas valid on 3.7.15 that the agent sets.
const PRAGMAS_OK: &[&str] = &[
    "PRAGMA JOURNAL_MODE=WAL",
    "PRAGMA SYNCHRONOUS=FULL",
    "PRAGMA BUSY_TIMEOUT=2000",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Production code of a file: no comment lines, and nothing from `#[cfg(test)]` on.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("#[cfg(test)]") {
            break;
        }
        if t.starts_with("//") {
            continue;
        }
        out.push((i + 1, t.to_ascii_uppercase()));
    }
    out
}

fn sqlite_facing_sources() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    files
        .into_iter()
        .filter(|f| {
            let n = f.file_name().unwrap().to_string_lossy();
            !n.contains("tests") && !n.ends_with("_tests.rs")
        })
        .map(|f| {
            let text = fs::read_to_string(&f).unwrap();
            (f, text)
        })
        .filter(|(_, text)| text.contains("dl_sqlite"))
        .collect()
}

#[test]
fn the_scan_sees_the_sqlite_stores() {
    let names: Vec<String> = sqlite_facing_sources()
        .iter()
        .map(|(f, _)| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    for want in [
        "batches.rs",
        "blobs.rs",
        "resnapshots.rs",
        "key_repairs.rs",
        "sqlite_state.rs",
        "site_event_store.rs",
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "{want} not scanned: {names:?}"
        );
    }
}

#[test]
fn production_sqlite_sql_stays_within_sqlite_3_7_15() {
    let mut hits = Vec::new();
    for (f, text) in sqlite_facing_sources() {
        for (line, code) in code_lines(&text) {
            for (needle, why) in ABOVE_FLOOR {
                if *needle == "PRAGMA " {
                    for tail in code.split("PRAGMA ").skip(1) {
                        let pragma = format!("PRAGMA{}", tail.replace(' ', ""));
                        if !PRAGMAS_OK
                            .iter()
                            .any(|p| pragma.starts_with(&p.replace(' ', "")))
                        {
                            hits.push(format!("{}:{line}: {why}: {}", f.display(), code.trim()));
                        }
                    }
                } else if code.contains(needle) {
                    hits.push(format!("{}:{line}: {needle} ({why})", f.display()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "SQL newer than SQLite 3.7.15 (older Windows ships less than the developer machine): {hits:#?}"
    );
}
