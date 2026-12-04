//! RT-2058: the agent links the operating system's SQLite (winsqlite3.dll), which on an older
//! Windows is below 3.24 and fails `INSERT ... ON CONFLICT` with `near "ON": syntax error`,
//! crash-looping pda-sync. The production SQL must stay valid on SQLite 3.7.15 (the floor of
//! `dl-sqlite`), so upserts are `UPDATE` + `INSERT OR IGNORE`.

use std::fs;
use std::path::{Path, PathBuf};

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

#[test]
fn production_sql_has_no_on_conflict_upsert() {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut hits = Vec::new();
    for f in files {
        let text = fs::read_to_string(&f).unwrap();
        for (i, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            if code.to_ascii_uppercase().contains("ON CONFLICT") {
                hits.push(format!("{}:{}", f.display(), i + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "ON CONFLICT needs SQLite 3.24, older Windows ships less: {hits:?}"
    );
}
