use super::*;
use dl_agent::sync_parity::KeyTimeRows;

fn present(spec: &TableSpec) -> Vec<String> {
    spec.key_columns
        .iter()
        .chain(spec.time_columns.iter())
        .map(|c| (*c).to_owned())
        .collect()
}

#[test]
fn every_data_type_reads_only_key_and_change_time() {
    let want = [
        (
            "orders",
            "SELECT CONVERT(nvarchar(200), [CheckNo]) AS k, CONVERT(varchar(23), COALESCE([LastChgTime], [CloseTime]), 126) AS t FROM dbo.[Invoice]",
        ),
        (
            "order_items",
            "SELECT CONVERT(nvarchar(200), [TrnSeq]) AS k, CONVERT(varchar(23), [TrnTime], 126) AS t FROM dbo.[Trn]",
        ),
        (
            "payments",
            "SELECT CONVERT(nvarchar(200), [PaymentNo]) AS k, CONVERT(varchar(23), [PayTime], 126) AS t FROM dbo.[Payment]",
        ),
        (
            "menu_items",
            "SELECT CONVERT(nvarchar(200), [ICode]) AS k, CONVERT(varchar(23), [LastChangeTime], 126) AS t FROM dbo.[ItemDef]",
        ),
    ];
    assert_eq!(SPECS.len(), want.len());
    for (spec, (dt, sql)) in SPECS.iter().zip(want) {
        assert_eq!(spec.data_type, dt);
        assert_eq!(spec.records_sql(&present(spec)).unwrap(), sql, "{dt}");
        assert!(
            spec.columns_sql()
                .unwrap()
                .contains(&format!("N'dbo.{}'", spec.table))
        );
    }
}

#[test]
fn menu_items_without_a_change_stamp_count_at_zero() {
    // Older SMILE builds (and the test fixture) have no ItemDef.LastChangeTime.
    let spec = &SPECS[3];
    let sql = spec
        .records_sql(&["ICode".to_owned(), "IName".into()])
        .unwrap();
    assert!(sql.contains("CAST(NULL AS varchar(23)) AS t"));
}

#[test]
fn site_time_converts_with_the_zone() {
    let ict = TimeZone::fixed("SE Asia Standard Time", 7 * 60);
    let t = LocalTime::parse("2026-12-08T17:00:00.250").unwrap();
    // 17:00:00.250 +07:00 = 10:00:00.250Z.
    assert_eq!(
        sp::iso_utc(utc_ms(&ict, &t).unwrap()),
        "2026-12-08T10:00:00.250Z"
    );
}

struct Fake {
    cols: Vec<String>,
    rows: Vec<(Option<String>, Option<String>)>,
    fail_table: &'static str,
    last: String,
}

impl ParityQuery for Fake {
    fn names(&mut self, sql: &str) -> Result<Vec<String>, String> {
        self.last = sql.to_owned();
        if sql.contains(self.fail_table) {
            return Err("SQL_229".into());
        }
        Ok(self.cols.clone())
    }
    fn pairs(&mut self, _sql: &str) -> Result<KeyTimeRows, String> {
        Ok(self.rows.clone())
    }
}

#[test]
fn collect_reports_each_data_type_and_its_error() {
    let mut q = Fake {
        cols: vec![
            "CheckNo".into(),
            "TrnSeq".into(),
            "PaymentNo".into(),
            "ICode".into(),
            "LastChgTime".into(),
            "TrnTime".into(),
        ],
        rows: vec![
            (Some("1".into()), Some("2026-12-08T16:00:00".into())),
            (Some("2".into()), Some("2026-12-08T18:00:00".into())),
        ],
        fail_table: "dbo.Payment'",
        last: String::new(),
    };
    let ict = TimeZone::fixed("ICT", 7 * 60);
    // Cut-off 10:00Z = 17:00 site time: the 18:00 record waits for a later tick.
    let as_of = sp::days_from_civil(2026, 12, 8) * 86_400_000 + 10 * 3_600_000;
    let items = collect(&mut q, &ict, as_of);
    let names: Vec<&str> = items.iter().map(|i| i.data_type.as_str()).collect();
    assert_eq!(names, ["orders", "order_items", "payments", "menu_items"]);
    assert_eq!(items[0].count, 1);
    assert_eq!(
        items[0].checksum,
        sp::canonical_checksum(&[sp::Record {
            key: "1".into(),
            change_ms: as_of - 3_600_000,
        }])
    );
    assert_eq!(items[2].error_code, "SQL_229");
    assert_eq!(items[2].count, 0);
    let r = report("muinebay", as_of, "", items);
    assert_eq!((r.module.as_str(), r.side.as_str()), ("pda-sync", "onprem"));
}

#[test]
fn a_database_not_reached_reports_every_data_type_with_the_code() {
    let r = failed_report("t", 0, "SQL_CONNECT");
    assert_eq!(r.error_code, "SQL_CONNECT");
    assert_eq!(r.items.len(), 4);
    assert!(
        r.items
            .iter()
            .all(|i| i.error_code == "SQL_CONNECT" && i.count == 0)
    );
}
