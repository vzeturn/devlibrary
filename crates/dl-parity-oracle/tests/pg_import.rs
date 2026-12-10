//! `pg-import`: the golden export pair through the real binary, and the refusals.
//! The fixtures under `tests/fixtures/pg-export` are synthetic, in the producer's format:
//! `equal` holds the rows of `a` in another order, `changed` differs in one cell.

use std::path::{Path, PathBuf};
use std::process::Command;

use dl_parity_oracle::pg_import::load_export;
use dl_parity_oracle::rules::Rules;
use dl_parity_oracle::value::canon;
use dl_parity_oracle::{compare, snapshot};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pg-export")
        .join(name)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("parity-pg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(args: &[&std::ffi::OsStr]) -> Option<i32> {
    Command::new(env!("CARGO_BIN_EXE_parity-oracle"))
        .args(args)
        .status()
        .unwrap()
        .code()
}

fn import(export: &str, out: &Path) -> Option<i32> {
    run(&[
        "pg-import".as_ref(),
        fixture(export).as_os_str(),
        "--out".as_ref(),
        out.as_os_str(),
    ])
}

fn diff(a: &Path, b: &Path, out: &Path) -> Option<i32> {
    run(&[
        "diff".as_ref(),
        a.as_os_str(),
        b.as_os_str(),
        "--out".as_ref(),
        out.as_os_str(),
    ])
}

#[test]
fn golden_pair_equal_exits_0_and_one_changed_cell_exits_1() {
    let d = tmp("golden");
    let (a, equal, changed) = (d.join("a"), d.join("equal"), d.join("changed"));
    assert_eq!(import("a", &a), Some(0));
    assert_eq!(import("equal", &equal), Some(0));
    assert_eq!(import("changed", &changed), Some(0));

    assert_eq!(diff(&a, &equal, &d.join("same")), Some(0));
    assert_eq!(diff(&a, &changed, &d.join("differs")), Some(1));
}

#[test]
fn the_changed_cell_is_the_only_difference_and_numbers_stay_exact() {
    let a = load_export(&fixture("a")).unwrap();
    let b = load_export(&fixture("changed")).unwrap();
    let report = compare(&a, &b, &Rules::default()).unwrap();

    let items = report.table("app.items").unwrap();
    assert_eq!((items.missing.len(), items.extra.len()), (1, 1));
    assert_eq!(report.differences(), 2);
    let price = |row: &[(String, dl_json::Value)]| {
        canon(&row.iter().find(|(c, _)| c == "price").unwrap().1)
    };
    assert_ne!(price(&items.missing[0].row), price(&items.extra[0].row));
}

#[test]
fn the_written_snapshot_loads_back_as_imported() {
    let d = tmp("roundtrip");
    let imported = load_export(&fixture("a")).unwrap();
    snapshot::write(&imported, &d).unwrap();
    let loaded = snapshot::load(&d).unwrap();

    assert_eq!(loaded.database, "synthetic-a");
    assert_eq!(loaded.tables.len(), 3);
    let report = compare(&imported, &loaded, &Rules::default()).unwrap();
    assert_eq!(report.differences(), 0);
}

/// A copy of fixture `a` with `manifest.json` edited by replacing `from` with `to`.
fn broken(name: &str, from: &str, to: &str) -> String {
    let d = tmp(name);
    for f in std::fs::read_dir(fixture("a")).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), d.join(f.file_name())).unwrap();
    }
    let m = std::fs::read_to_string(d.join("manifest.json")).unwrap();
    assert!(m.contains(from), "manifest lacks {from}");
    std::fs::write(d.join("manifest.json"), m.replacen(from, to, 1)).unwrap();
    load_export(&d).unwrap_err().to_string()
}

#[test]
fn refuses_a_wrong_hash_row_count_or_path() {
    let hash = broken("hash", "\"sha256\": \"", "\"sha256\": \"0");
    assert!(hash.contains("SHA-256"), "{hash}");
    let rows = broken("rows", "\"rows\": 2", "\"rows\": 3");
    assert!(rows.contains("the manifest says 3"), "{rows}");
    let path = broken("path", "\"file\": \"", "\"file\": \"../");
    assert!(path.contains("bad file name"), "{path}");
    let table = broken("table", "\"table\": \"", "\"table\": \"../");
    assert!(table.contains("bad file name"), "{table}");
}

#[test]
fn an_export_without_its_manifest_exits_2() {
    let d = tmp("unfinished");
    let code = run(&[
        "pg-import".as_ref(),
        d.as_os_str(),
        "--out".as_ref(),
        d.join("out").as_os_str(),
    ]);
    assert_eq!(code, Some(2));
}
