//! Unit tests of the column-level allowlist; no database needed.

use dl_json::Value;
use dl_parity_oracle::TableDiff;
use dl_parity_oracle::diff::{Changed, ColumnDiff, RowDiff};

use super::{parse, violations};

const LIST: &str = "\
TmpTrn | cash/tender | changed NewTrn | gap | cite
VoidTrn | discount/remove | extra TrnCode=110 BaseTTL=-2500 | gap | cite
";

fn table(name: &str) -> TableDiff {
    TableDiff {
        table: format!("dbo.{name}"),
        in_a: true,
        in_b: true,
        ..TableDiff::default()
    }
}

fn changed(columns: &[&str]) -> TableDiff {
    let mut td = table("TmpTrn");
    td.changed.push(Changed {
        key: "TrnSeq=1".into(),
        columns: columns
            .iter()
            .map(|c| ColumnDiff {
                column: (*c).to_owned(),
                a: Value::from("1".to_owned()),
                b: Value::from("2".to_owned()),
            })
            .collect(),
    });
    td
}

fn void_row(total: &str) -> RowDiff {
    RowDiff {
        key: "TrnSeq=3".into(),
        row: vec![
            ("TrnCode".into(), Value::from("110".to_owned())),
            ("BaseTTL".into(), Value::from(total.to_owned())),
        ],
    }
}

#[test]
fn scenario_allow_money_drift_in_a_listed_table_fails() {
    let list = parse(LIST);
    assert!(violations(&list, "cash/tender", &changed(&["NewTrn"])).is_empty());
    let got = violations(&list, "cash/tender", &changed(&["NewTrn", "BaseTTL"]));
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("BaseTTL"), "{got:?}");
}

#[test]
fn scenario_allow_is_scoped_to_its_phase() {
    let list = parse(LIST);
    assert_eq!(
        violations(&list, "cash/close", &changed(&["NewTrn"])).len(),
        1
    );
}

#[test]
fn scenario_allow_row_line_takes_one_pinned_row() {
    let list = parse(
        &LIST
            .replace("BaseTTL=-2500", "BaseTTL=\"-2500\"")
            .replace("TrnCode=110", "TrnCode=\"110\""),
    );
    let mut td = table("VoidTrn");
    td.extra.push(void_row("-2500"));
    assert!(violations(&list, "discount/remove", &td).is_empty());
    td.extra.push(void_row("-2500"));
    assert_eq!(
        violations(&list, "discount/remove", &td).len(),
        1,
        "second row"
    );
    td.extra = vec![void_row("-9999")];
    assert_eq!(
        violations(&list, "discount/remove", &td).len(),
        1,
        "other amount"
    );
    td.extra = Vec::new();
    td.missing = vec![void_row("-2500")];
    assert_eq!(
        violations(&list, "discount/remove", &td).len(),
        1,
        "other side"
    );
}

#[test]
fn scenario_allow_never_covers_a_one_sided_column() {
    let list = parse(LIST);
    let mut td = table("TmpTrn");
    td.columns_only_b = vec!["Extra".into()];
    assert_eq!(violations(&list, "cash/tender", &td).len(), 1);
}

#[test]
fn scenario_allow_file_parses() {
    assert!(!parse(include_str!("../../scenarios/known-diffs.txt")).is_empty());
}
