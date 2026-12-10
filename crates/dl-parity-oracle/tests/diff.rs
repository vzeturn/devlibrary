//! The diff on in-memory snapshots: every rule, every kind of difference, every exit code,
//! and the snapshot files round trip.

use std::path::PathBuf;

use dl_json::Value;
use dl_parity_oracle::rules::Rules;
use dl_parity_oracle::value::canon;
use dl_parity_oracle::{
    Column, EXIT_DIFFERENT, EXIT_EQUAL, EXIT_ERROR, Error, Snapshot, Table, compare, exit_code,
    report, run_diff, snapshot,
};

fn v(s: &str) -> Value {
    let raw = dl_json::ParseOptions {
        max_depth: 8,
        keep_raw_numbers: true,
    };
    dl_json::parse_with(s, raw).unwrap()
}

fn table(name: &str, cols: &[&str], key: &[&str], rows: &[&[&str]]) -> Table {
    Table {
        name: name.to_owned(),
        columns: cols.iter().map(|c| Column::new(c, "x")).collect(),
        key: key.iter().map(|k| (*k).to_owned()).collect(),
        rows: rows
            .iter()
            .map(|r| r.iter().map(|c| v(c)).collect())
            .collect(),
    }
}

fn snap(db: &str, tables: Vec<Table>) -> Snapshot {
    let mut s = Snapshot {
        database: db.to_owned(),
        ..Snapshot::default()
    };
    for t in tables {
        s.insert(t);
    }
    s
}

/// A tmpInvoice/tmpTrn pair: check `no` with `total` and one line priced `price`.
fn pos(db: &str, no: i64, total: &str, text: &str) -> Snapshot {
    snap(
        db,
        vec![
            table(
                "dbo.tmpInvoice",
                &["CheckNo", "SubTotal", "OpenTime", "TableNo"],
                &["CheckNo"],
                &[&[&no.to_string(), total, "\"2026-12-07 10:00:00\"", text]],
            ),
            table(
                "dbo.tmpTrn",
                &["CheckNo", "TrnSeq", "ItemCode"],
                &["CheckNo", "TrnSeq"],
                &[
                    &[&no.to_string(), &(no * 10).to_string(), "\"A01\""],
                    &[&no.to_string(), &(no * 10 + 1).to_string(), "\"B02\""],
                ],
            ),
        ],
    )
}

fn rules(text: &str) -> Rules {
    Rules::parse(text).unwrap()
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir()
        .join("dl-parity-oracle-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn identical_snapshots_are_equal_exit_0() {
    let a = pos("a", 5, "100.00", "\"T1\"");
    let r = compare(&a, &a.clone(), &Rules::default()).unwrap();
    assert_eq!(r.differences(), 0);
    assert_eq!(exit_code(&Ok(r)), EXIT_EQUAL);
}

#[test]
fn missing_extra_and_changed_rows_with_changed_columns_exit_1() {
    let a = snap(
        "a",
        vec![table(
            "dbo.T",
            &["Id", "Name", "Qty"],
            &["Id"],
            &[&["1", "\"x\"", "1"], &["2", "\"y\"", "2"]],
        )],
    );
    let b = snap(
        "b",
        vec![table(
            "dbo.T",
            &["Id", "Name", "Qty"],
            &["Id"],
            &[&["2", "\"y\"", "3"], &["3", "\"z\"", "1"]],
        )],
    );
    let r = compare(&a, &b, &Rules::default()).unwrap();
    let t = r.table("T").unwrap();
    assert_eq!(t.missing.len(), 1);
    assert_eq!(t.missing[0].key, "Id=1");
    assert_eq!(t.extra.len(), 1);
    assert_eq!(t.extra[0].key, "Id=3");
    assert_eq!(t.changed.len(), 1);
    assert_eq!(t.changed[0].key, "Id=2");
    assert_eq!(t.changed[0].columns.len(), 1);
    assert_eq!(t.changed[0].columns[0].column, "Qty");
    assert_eq!(t.changed[0].columns[0].a, v("2"));
    assert_eq!(t.changed[0].columns[0].b, v("3"));
    assert_eq!(r.differences(), 3);
    assert_eq!(exit_code(&Ok(r)), EXIT_DIFFERENT);
}

#[test]
fn tables_and_columns_on_one_side_only_count() {
    let a = snap(
        "a",
        vec![
            table("dbo.Only", &["Id"], &["Id"], &[&["1"]]),
            table("dbo.T", &["Id", "Old"], &["Id"], &[&["1", "0"]]),
        ],
    );
    let b = snap(
        "b",
        vec![
            table("dbo.T", &["Id", "New"], &["Id"], &[&["1", "0"]]),
            table("dbo.Fresh", &["Id"], &["Id"], &[]),
        ],
    );
    let r = compare(&a, &b, &Rules::default()).unwrap();
    assert!(!r.table("Only").unwrap().in_b);
    assert!(!r.table("Fresh").unwrap().in_a);
    let t = r.table("T").unwrap();
    assert_eq!(t.columns_only_a, ["Old"]);
    assert_eq!(t.columns_only_b, ["New"]);
    assert_eq!(r.differences(), 4);
}

#[test]
fn a_table_without_key_matches_rows_by_every_column_and_counts_duplicates() {
    let a = snap(
        "a",
        vec![table("dbo.Log", &["Msg"], &[], &[&["\"x\""], &["\"x\""]])],
    );
    let b = snap(
        "b",
        vec![table(
            "dbo.Log",
            &["Msg"],
            &[],
            &[&["\"x\""], &["\"x\""], &["\"x\""]],
        )],
    );
    let r = compare(&a, &b, &Rules::default()).unwrap();
    let t = r.table("dbo.Log").unwrap();
    assert!(t.missing.is_empty());
    assert_eq!(t.extra.len(), 1);
    assert_eq!(t.extra[0].key, "Msg=\"x\" #3");
}

#[test]
fn ignore_table_glob_leaves_tables_out() {
    let a = snap(
        "a",
        vec![table("dbo.Pda_SyncCommandLog", &["Id"], &["Id"], &[])],
    );
    let b = snap(
        "b",
        vec![table("dbo.Pda_SyncCommandLog", &["Id"], &["Id"], &[&["1"]])],
    );
    assert_eq!(compare(&a, &b, &Rules::default()).unwrap().differences(), 1);
    let r = compare(
        &a,
        &b,
        &rules("[[ignore_table]]\nmatch = \"Pda_*\"\nreason = \"agent-only journal\"\n"),
    )
    .unwrap();
    assert_eq!(r.differences(), 0);
    assert_eq!(r.ignored_tables, ["dbo.Pda_SyncCommandLog"]);
    assert!(r.tables.is_empty());
}

#[test]
fn ignore_column_glob_drops_columns() {
    let a = pos("a", 5, "100", "\"T1\"");
    let mut b = pos("b", 5, "100", "\"T1\"");
    b.tables.get_mut("dbo.tmpInvoice").unwrap().rows[0][2] = v("\"2026-12-07 10:05:00\"");
    assert_eq!(compare(&a, &b, &Rules::default()).unwrap().differences(), 1);
    let r = compare(
        &a,
        &b,
        &rules("[[ignore_column]]\nmatch = [\"*.OpenTime\"]\nreason = \"wall clock\"\n"),
    )
    .unwrap();
    assert_eq!(r.differences(), 0);
}

#[test]
fn remap_numbers_identities_by_order_of_appearance_across_tables() {
    let a = pos("a", 5, "100", "\"T1\"");
    let b = pos("b", 7, "100", "\"T1\"");
    let before = compare(&a, &b, &Rules::default()).unwrap();
    assert_eq!(before.differences(), 6);
    let rule =
        "[[remap]]\nmatch = [\"CheckNo\", \"TrnSeq\"]\nreason = \"counters differ per branch\"\n";
    assert_eq!(compare(&a, &b, &rules(rule)).unwrap().differences(), 0);
    // A line pointing at another check stays a difference after the remap.
    let mut c = pos("c", 7, "100", "\"T1\"");
    c.tables.get_mut("dbo.tmpTrn").unwrap().rows[1][0] = v("8");
    assert!(compare(&a, &c, &rules(rule)).unwrap().differences() > 0);
}

#[test]
fn round_by_decdiv_normalises_money() {
    let a = pos("a", 5, "100.004", "\"T1\"");
    let b = pos("b", 5, "100.00", "\"T1\"");
    assert_eq!(compare(&a, &b, &Rules::default()).unwrap().differences(), 1);
    let ok = "[[round]]\nmatch = \"*.SubTotal\"\ndecdiv = 100\nreason = \"GlobPara DecDiv\"\n";
    assert_eq!(compare(&a, &b, &rules(ok)).unwrap().differences(), 0);
    let coarse = pos("c", 5, "100.6", "\"T1\"");
    let whole = "[[round]]\nmatch = \"SubTotal\"\ndecdiv = 1\nreason = \"VND\"\n";
    let r = compare(&a, &coarse, &rules(whole)).unwrap();
    let t = r.table("tmpInvoice").unwrap();
    assert_eq!(canon(&t.changed[0].columns[0].a), "n:100");
    assert_eq!(canon(&t.changed[0].columns[0].b), "n:101");
}

#[test]
fn trim_cuts_trailing_spaces_only() {
    let a = pos("a", 5, "1", "\"T1   \"");
    let b = pos("b", 5, "1", "\"T1\"");
    assert_eq!(compare(&a, &b, &Rules::default()).unwrap().differences(), 1);
    let rule = "[[trim]]\nmatch = \"*\"\nreason = \"char(n) padding\"\n";
    assert_eq!(compare(&a, &b, &rules(rule)).unwrap().differences(), 0);
    let lead = pos("c", 5, "1", "\"  T1\"");
    assert_eq!(compare(&a, &lead, &rules(rule)).unwrap().differences(), 1);
}

#[test]
fn a_rule_without_reason_is_an_error_exit_2() {
    for bad in [
        "[[ignore_column]]\nmatch = \"*.WSID\"\n",
        "[[ignore_column]]\nmatch = \"*.WSID\"\nreason = \"  \"\n",
        "[[round]]\nmatch = \"*\"\nreason = \"x\"\n",
        "[[round]]\nmatch = \"*\"\ndecdiv = 3\nreason = \"x\"\n",
        "[[nonsense]]\nmatch = \"*\"\nreason = \"x\"\n",
        "[[trim]]\nmatch = \"*\"\nreason = \"x\"\ncolour = 1\n",
        "[[trim]]\nreason = \"x\"\n",
    ] {
        let e = Rules::parse(bad).unwrap_err();
        assert_eq!(exit_code(&Err(e)), EXIT_ERROR, "{bad}");
    }
    assert!(Rules::parse(bad_reason()).unwrap_err().0.contains("reason"));
}

fn bad_reason() -> &'static str {
    "[[ignore_table]]\nmatch = \"Pda_*\"\n"
}

#[test]
fn snapshot_files_round_trip_and_reject_tampering() {
    let a = pos("a", 5, "100.50", "\"T1 \"");
    let dir = tmp("roundtrip");
    snapshot::write(&a, &dir).unwrap();
    let back = snapshot::load(&dir).unwrap();
    assert_eq!(back, a);
    let manifest = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
    assert!(manifest.contains("\"sha256\""));
    assert!(manifest.contains("\"rows\": 2"));
    let f = dir.join("dbo.tmpTrn.jsonl");
    let body = std::fs::read_to_string(&f).unwrap();
    assert_eq!(body.lines().count(), 2);
    std::fs::write(&f, body.replace("A01", "A02")).unwrap();
    let e: Error = snapshot::load(&dir).unwrap_err();
    assert!(e.0.contains("SHA-256"), "{e}");
}

#[test]
fn run_diff_writes_both_reports_and_maps_exit_codes() {
    let root = tmp("run");
    let (da, db, out) = (root.join("a"), root.join("b"), root.join("out"));
    snapshot::write(&pos("a", 5, "100", "\"T1\""), &da).unwrap();
    snapshot::write(&pos("b", 7, "100", "\"T1\""), &db).unwrap();
    let rules_file = root.join("oracle-ignore.toml");
    std::fs::write(
        &rules_file,
        "[[remap]]\nmatch = [\"CheckNo\", \"TrnSeq\"]\nreason = \"counters\"\n",
    )
    .unwrap();
    assert_eq!(
        exit_code(&run_diff(&da, &db, Some(&rules_file), &out)),
        EXIT_EQUAL
    );
    let outcome = run_diff(&da, &db, None, &out);
    assert_eq!(exit_code(&outcome), EXIT_DIFFERENT);
    let json = dl_json::parse(&std::fs::read_to_string(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(json.get("equal"), Some(&Value::Bool(false)));
    assert_eq!(json.get("differences").and_then(Value::as_u64), Some(6));
    let md = std::fs::read_to_string(out.join("report.md")).unwrap();
    assert!(md.contains("**different**"));
    assert!(md.contains("missing in B"));
    assert_eq!(md, report::markdown(&outcome.unwrap()));
    std::fs::write(&rules_file, "[[remap]]\nmatch = \"CheckNo\"\n").unwrap();
    assert_eq!(
        exit_code(&run_diff(&da, &db, Some(&rules_file), &out)),
        EXIT_ERROR
    );
    assert_eq!(
        exit_code(&run_diff(&da, &root.join("none"), None, &out)),
        EXIT_ERROR
    );
}

#[test]
fn the_select_reads_named_columns_only() {
    let cols = [
        Column::new("Check]No", "int"),
        Column::new("Item Code", "nvarchar"),
    ];
    assert_eq!(
        snapshot::select_sql("dbo", "tmp Trn", &cols),
        "SELECT [Check]]No], [Item Code] FROM [dbo].[tmp Trn]"
    );
    assert_eq!(
        snapshot::split_name("tmpTrn"),
        ("dbo".to_owned(), "tmpTrn".to_owned())
    );
    assert_eq!(
        snapshot::split_name("x.Para"),
        ("x".to_owned(), "Para".to_owned())
    );
    assert_eq!(snapshot::file_name("dbo.a/b"), "dbo.a_b.jsonl");
}
