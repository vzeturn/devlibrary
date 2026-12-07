use super::*;
use std::sync::Mutex;

fn rec(key: &str, change_ms: i64) -> Record {
    Record {
        key: key.into(),
        change_ms,
    }
}

#[test]
fn checksum_matches_the_shared_vector() {
    // docs/SYNC_PARITY.md: [{id:"a",t:1},{id:"b",t:2}] -> sha256("a|1\nb|2").
    let want = dl_encoding::hex::encode(Sha256::digest(b"a|1\nb|2"));
    assert_eq!(canonical_checksum(&[rec("a", 1), rec("b", 2)]), want);
    assert_eq!(
        want,
        "245736422445f08a1a0891e12f60115d86653d9c3b0a7afe09c60a4d1abab8d6"
    );
}

#[test]
fn checksum_orders_by_key_as_text() {
    let a = canonical_checksum(&[rec("b", 2), rec("a", 1)]);
    assert_eq!(a, canonical_checksum(&[rec("a", 1), rec("b", 2)]));
    // String compare, not numeric: "10" < "9".
    let want = dl_encoding::hex::encode(Sha256::digest(b"10|5\n9|4"));
    assert_eq!(canonical_checksum(&[rec("9", 4), rec("10", 5)]), want);
}

#[test]
fn empty_checksum_is_sha256_of_nothing() {
    assert_eq!(
        canonical_checksum(&[]),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn cutoff_is_the_previous_five_minute_mark() {
    // 2026-12-08T10:07:30Z -> 10:00:00Z.
    let now = days_from_civil(2026, 12, 8) * 86_400_000 + (10 * 3600 + 7 * 60 + 30) * 1000;
    assert_eq!(iso_utc(cutoff_ms(now)), "2026-12-08T10:00:00Z");
    let on_mark = days_from_civil(2026, 12, 8) * 86_400_000 + 10 * 3_600_000;
    assert_eq!(iso_utc(cutoff_ms(on_mark)), "2026-12-08T09:55:00Z");
}

#[test]
fn iso_utc_formats_millis_only_when_set() {
    assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso_utc(1_234), "1970-01-01T00:00:01.234Z");
    assert_eq!(iso_utc(951_782_400_000), "2000-02-29T00:00:00Z");
}

#[test]
fn item_counts_only_records_up_to_the_cutoff() {
    let it = Item::of("orders", &[rec("a", 1), rec("b", 2), rec("c", 9)], 2);
    assert_eq!(it.count, 2);
    assert_eq!(it.checksum, canonical_checksum(&[rec("a", 1), rec("b", 2)]));
    assert_eq!(it.latest_change_ms, Some(2));
    let none = Item::of("orders", &[rec("c", 9)], 2);
    assert_eq!((none.count, none.latest_change_ms), (0, None));
}

#[test]
fn report_json_carries_only_figures() {
    let r = Report {
        tenant_id: "t1".into(),
        module: "pda-sync".into(),
        side: "onprem".into(),
        as_of_ms: 0,
        error_code: String::new(),
        items: vec![
            Item::of("orders", &[rec("a", 1_000)], 5_000),
            Item::failed("payments", "TABLE_MISSING"),
        ],
    };
    let v = dl_json::parse(&r.to_json()).unwrap();
    assert_eq!(v["tenant_id"], "t1");
    assert_eq!(v["module"], "pda-sync");
    assert_eq!(v["side"], "onprem");
    assert_eq!(v["as_of"], "1970-01-01T00:00:00Z");
    assert_eq!(v["items"][0]["data_type"], "orders");
    assert_eq!(v["items"][0]["count"], 1);
    assert_eq!(v["items"][0]["latest_change_at"], "1970-01-01T00:00:01Z");
    assert_eq!(v["items"][1]["error_code"], "TABLE_MISSING");
    assert!(v["items"][1]["latest_change_at"].is_null());
    assert!(!r.to_json().contains("\"a\""), "no key leaves the machine");
}

#[test]
fn local_time_parses_style_126() {
    let t = LocalTime::parse("2026-12-08T09:58:12.997").unwrap();
    assert_eq!(
        (t.year, t.month, t.day, t.hour, t.minute, t.second, t.milli),
        (2026, 12, 8, 9, 58, 12, 997)
    );
    assert_eq!(LocalTime::parse("2026-12-08T09:58:12").unwrap().milli, 0);
    assert_eq!(
        LocalTime::parse("2026-12-08T09:58:12.5").unwrap().milli,
        500
    );
    assert_eq!(
        LocalTime::parse("2026-12-08T09:58:12.1234567")
            .unwrap()
            .milli,
        123
    );
    assert!(LocalTime::parse("2026-13-08T09:58:12").is_none());
    assert!(LocalTime::parse("garbage").is_none());
    assert_eq!(
        LocalTime::parse("1970-01-01T00:00:01.250")
            .unwrap()
            .as_if_utc_ms(),
        1_250
    );
}

const ORDERS: TableSpec = TableSpec {
    data_type: "orders",
    table: "Invoice",
    key_columns: &["CheckNo"],
    time_columns: &["LastChgTime", "CloseTime"],
};

#[test]
fn records_sql_uses_the_time_columns_the_table_has() {
    let all = vec![
        "CheckNo".to_owned(),
        "lastchgtime".into(),
        "CloseTime".into(),
    ];
    assert_eq!(
        ORDERS.records_sql(&all).unwrap(),
        "SELECT CONVERT(nvarchar(200), [CheckNo]) AS k, CONVERT(varchar(23), COALESCE([LastChgTime], [CloseTime]), 126) AS t FROM dbo.[Invoice]"
    );
    let one = vec!["CheckNo".to_owned(), "CloseTime".into()];
    assert!(
        ORDERS
            .records_sql(&one)
            .unwrap()
            .contains("CONVERT(varchar(23), [CloseTime], 126)")
    );
    let none = vec!["CheckNo".to_owned()];
    assert!(
        ORDERS
            .records_sql(&none)
            .unwrap()
            .contains("CAST(NULL AS varchar(23))")
    );
    assert_eq!(
        ORDERS.columns_sql().unwrap(),
        "SELECT c.name FROM sys.columns AS c WHERE c.object_id = OBJECT_ID(N'dbo.Invoice')"
    );
}

#[test]
fn spec_identifiers_are_checked() {
    let bad = TableSpec {
        table: "Invoice]; DROP TABLE x;--",
        ..ORDERS
    };
    assert!(bad.columns_sql().is_none());
    assert!(bad.records_sql(&["CheckNo".into()]).is_none());
    let multi = TableSpec {
        key_columns: &["RVC", "CheckNo"],
        time_columns: &[],
        ..ORDERS
    };
    assert!(multi.records_sql(&[]).unwrap().starts_with(
        "SELECT CONVERT(nvarchar(200), [RVC]) + N':' + CONVERT(nvarchar(200), [CheckNo]) AS k"
    ));
}

struct FakeQuery {
    cols: Vec<String>,
    rows: Vec<(Option<String>, Option<String>)>,
    seen: Vec<String>,
}

impl ParityQuery for FakeQuery {
    fn names(&mut self, sql: &str) -> Result<Vec<String>, String> {
        self.seen.push(sql.into());
        Ok(self.cols.clone())
    }
    fn pairs(&mut self, sql: &str) -> Result<KeyTimeRows, String> {
        self.seen.push(sql.into());
        Ok(self.rows.clone())
    }
}

fn plus7(t: &LocalTime) -> Option<i64> {
    Some(t.as_if_utc_ms() - 7 * 3_600_000)
}

#[test]
fn read_records_converts_site_time_and_skips_null_keys() {
    let mut q = FakeQuery {
        cols: vec!["CheckNo".into(), "LastChgTime".into()],
        rows: vec![
            (Some("12".into()), Some("1970-01-01T07:00:01.000".into())),
            (Some("13".into()), None),
            (None, Some("1970-01-01T07:00:00".into())),
        ],
        seen: vec![],
    };
    let got = read_records(&mut q, &ORDERS, &plus7).unwrap();
    assert_eq!(got, vec![rec("12", 1_000), rec("13", 0)]);
    assert_eq!(q.seen.len(), 2);
}

#[test]
fn read_records_reports_codes() {
    let mut missing = FakeQuery {
        cols: vec![],
        rows: vec![],
        seen: vec![],
    };
    assert_eq!(
        read_records(&mut missing, &ORDERS, &plus7).unwrap_err(),
        "TABLE_MISSING"
    );
    let mut no_key = FakeQuery {
        cols: vec!["LastChgTime".into()],
        rows: vec![],
        seen: vec![],
    };
    assert_eq!(
        read_records(&mut no_key, &ORDERS, &plus7).unwrap_err(),
        "KEY_COLUMN_MISSING"
    );
    let mut bad_time = FakeQuery {
        cols: vec!["CheckNo".into()],
        rows: vec![(Some("1".into()), Some("not a time".into()))],
        seen: vec![],
    };
    assert_eq!(
        read_records(&mut bad_time, &ORDERS, &plus7).unwrap_err(),
        "BAD_TIME"
    );
}

fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |n| {
        pairs
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, v)| (*v).to_owned())
    }
}

#[test]
fn hook_is_on_only_with_a_key() {
    assert!(HookConfig::from_env(&env(&[]), "pda-order").is_none());
    let h = HookConfig::from_env(&env(&[(ENV_KEY, "k3y")]), "pda-order").unwrap();
    assert_eq!(
        (h.hub.as_str(), h.project.as_str()),
        (DEFAULT_HUB, "pda-order")
    );
    assert_eq!(h.url(), "https://rt.hubvn.dev/hooks/sync/pda-order/k3y");
    assert!(!format!("{h:?}").contains("k3y"), "Debug hides the key");
    assert!(HookConfig::from_env(&env(&[(ENV_KEY, "k3y"), (ENV_SWITCH, "off")]), "p").is_none());
    assert!(HookConfig::from_env(&env(&[(ENV_KEY, "a/b")]), "p").is_none());
    let o = HookConfig::from_env(
        &env(&[
            (ENV_KEY, "k"),
            (ENV_HUB, "http://hub.test/"),
            (ENV_PROJECT, "x"),
        ]),
        "p",
    )
    .unwrap();
    assert_eq!(o.url(), "http://hub.test/hooks/sync/x/k");
}

struct FakeHub {
    answers: Mutex<Vec<Result<u16, ()>>>,
    calls: Mutex<Vec<String>>,
}

impl Transport for FakeHub {
    fn send(
        &self,
        method: &str,
        url: &str,
        _headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), crate::Error> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{method} {url} {}", body.len()));
        match self.answers.lock().unwrap().remove(0) {
            Ok(c) => Ok((c, b"{\"stored\":1}".to_vec())),
            Err(()) => Err(crate::Error::Transport("down".into())),
        }
    }
}

fn report() -> Report {
    Report {
        tenant_id: "t".into(),
        module: "pda-sync".into(),
        side: "onprem".into(),
        as_of_ms: 0,
        error_code: String::new(),
        items: vec![Item::of("orders", &[], 0)],
    }
}

#[test]
fn post_retries_with_backoff_until_accepted() {
    let hub = FakeHub {
        answers: Mutex::new(vec![Err(()), Ok(503), Ok(202)]),
        calls: Mutex::new(vec![]),
    };
    let hook = HookConfig::from_env(&env(&[(ENV_KEY, "k")]), "pda-order").unwrap();
    let waits = Mutex::new(vec![]);
    let sleep = |d: Duration| {
        waits.lock().unwrap().push(d);
        true
    };
    assert_eq!(post_report(&hub, &hook, &report(), 4, &sleep), Ok(()));
    assert_eq!(hub.calls.lock().unwrap().len(), 3);
    assert_eq!(
        *waits.lock().unwrap(),
        vec![Duration::from_secs(2), Duration::from_secs(4)]
    );
}

#[test]
fn post_stops_on_a_client_error_and_on_shutdown() {
    let hook = HookConfig::from_env(&env(&[(ENV_KEY, "k")]), "pda-order").unwrap();
    let hub = FakeHub {
        answers: Mutex::new(vec![Ok(404)]),
        calls: Mutex::new(vec![]),
    };
    assert_eq!(
        post_report(&hub, &hook, &report(), 4, &|_| true),
        Err(PostError::Status(404))
    );
    let hub = FakeHub {
        answers: Mutex::new(vec![Ok(500)]),
        calls: Mutex::new(vec![]),
    };
    assert_eq!(
        post_report(&hub, &hook, &report(), 4, &|_| false),
        Err(PostError::Cancelled)
    );
    let shown = PostError::Status(404).to_string();
    assert!(!shown.contains("hooks"), "errors never carry the URL");
}

#[test]
fn backoff_doubles_and_caps() {
    assert_eq!(backoff(1), Duration::from_secs(2));
    assert_eq!(backoff(3), Duration::from_secs(8));
    assert_eq!(backoff(20), Duration::from_secs(60));
}
