use dl_json::Value;

use super::sql::{Querier, collect_source, is_secret_name, urls};
use super::*;

fn obj(v: &str) -> Value {
    dl_json::parse(v).expect("json")
}

#[test]
fn matches_sender_names_and_whole_word_fast_only() {
    assert!(matches(&["SMILE PMS Sync"]));
    assert!(matches(&["C:\\Tools\\VNPT\\sender.exe"]));
    assert!(matches(&["Hoa Don Dien Tu"]));
    assert!(matches(&["run fast now"]));
    assert!(matches(&["FAST"]));
    assert!(!matches(&["breakfast service"]));
    assert!(!matches(&["fast2"]));
    assert!(!matches(&["Print Spooler"]));
}

#[test]
fn suspects_name_the_provider_or_e_invoicing() {
    assert!(suspect(&["VNPT-Bridge"]));
    assert!(suspect(&["e-invoice sender"]));
    assert!(!suspect(&["SMILE PMS"]));
}

#[test]
fn redaction_removes_credentials_and_keeps_the_rest() {
    let cases = [
        (
            "Server=db;User Id=sa;Password=Sup3r Secret;Database=x",
            "Server=db;User Id=sa;Password=***;Database=x",
        ),
        ("https://user:pw@host/path", "https://***:***@host/path"),
        (
            "curl -H \"Authorization: Bearer abc.def-123\" x",
            "curl -H \"Authorization: Bearer ***\" x",
        ),
        (
            "tool.exe -u admin:hunter2 /run",
            "tool.exe -u admin:*** /run",
        ),
        ("tool.exe --user=admin:hunter2", "tool.exe --user=admin:***"),
        ("sender.exe -p secret1 -x", "sender.exe -p *** -x"),
        ("sender.exe /p:secret1", "sender.exe /p:***"),
        ("sender.exe -PSecret1", "sender.exe -P***"),
        // As the Go agent: a name=value pair runs to the next ; & or line end.
        ("sender.exe --password=x y", "sender.exe --password=***"),
        ("sender.exe --password x y", "sender.exe --password *** y"),
        ("apikey: abcdef", "apikey: ***"),
        ("mat_khau = 123;next=1", "mat_khau = ***;next=1"),
        ("nothing secret here", "nothing secret here"),
    ];
    for (input, want) in cases {
        assert_eq!(redact(input), want, "input: {input}");
    }
    // The password never survives, whatever the shape.
    for s in [
        "pwd=hunter2",
        "x-api-key: hunter2",
        "token='hunter2'",
        "-pwd hunter2",
        "{password: hunter2}",
    ] {
        assert!(
            !redact(s).contains("hunter2"),
            "leaked from {s}: {}",
            redact(s)
        );
    }
}

#[test]
fn clip_cuts_on_a_character_boundary_and_marks_the_cut() {
    assert_eq!(clip("  short  ", 20), "short");
    let long = "é".repeat(100);
    let c = clip(&long, 11);
    assert!(c.ends_with('…'));
    assert!(c.len() <= 11);
    assert_eq!(clip("a\0b", 10), "ab");
}

#[test]
fn schtasks_rows_are_filtered_folded_and_redacted() {
    let csv = "\u{feff}\"HostName\",\"TaskName\",\"Next Run Time\",\"Status\",\"Logon Mode\",\"Last Run Time\",\"Last Result\",\"Author\",\"Task To Run\",\"Start In\",\"Comment\",\"Scheduled Task State\",\"Idle Time\",\"Power Management\",\"Run As User\"\r\n\
\"PC\",\"\\SMILE Sync\",\"N/A\",\"Ready\",\"Interactive\",\"01/12/2026 1:00:00\",\"0\",\"x\",\"C:\\smile\\sync.exe -p hunter2\",\"\",\"\",\"Enabled\",\"\",\"\",\"SYSTEM\"\r\n\
\"PC\",\"\\SMILE Sync\",\"N/A\",\"Ready\",\"Interactive\",\"01/12/2026 1:00:00\",\"0\",\"x\",\"C:\\smile\\sync.exe -p hunter2\",\"\",\"\",\"Enabled\",\"\",\"\",\"SYSTEM\"\r\n\
\"HostName\",\"TaskName\",\"Next Run Time\",\"Status\",\"Logon Mode\",\"Last Run Time\",\"Last Result\",\"Author\",\"Task To Run\",\"Start In\",\"Comment\",\"Scheduled Task State\",\"Idle Time\",\"Power Management\",\"Run As User\"\r\n\
\"PC\",\"\\Defrag\",\"N/A\",\"Ready\",\"\",\"\",\"0\",\"MS\",\"defrag.exe\",\"\",\"\",\"\",\"\",\"\",\"SYSTEM\"\r\n";
    let tasks = parse_schtasks_csv(csv);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let t = &tasks[0];
    assert_eq!(text(t, "task_name"), "\\SMILE Sync");
    assert_eq!(text(t, "status"), "Ready");
    assert_eq!(text(t, "run_as"), "SYSTEM");
    assert!(!text(t, "task_to_run").contains("hunter2"));
    assert_eq!(text(t, "raw"), "", "a known header keeps no raw row");
}

#[test]
fn a_localised_schtasks_header_keeps_the_raw_row() {
    let csv = "\"a\",\"b\",\"c\"\n\"PC\",\"\\HDDT job\",\"x\"\n";
    let tasks = parse_schtasks_csv(csv);
    assert_eq!(tasks.len(), 1);
    assert!(text(&tasks[0], "raw").contains("HDDT job"));
}

#[test]
fn services_and_processes_keep_only_sender_looking_rows() {
    let svc = "\"Name\",\"DisplayName\",\"State\",\"StartMode\",\"DelayedAutoStart\",\"PathName\"\n\
\"SmileSync\",\"SMILE Sync\",\"Running\",\"Auto\",\"True\",\"C:\\smile\\s.exe -pwd hunter2\"\n\
\"Spooler\",\"Print Spooler\",\"Running\",\"Auto\",\"False\",\"C:\\Windows\\spoolsv.exe\"\n";
    let items = parse_services_csv(svc);
    assert_eq!(items.len(), 1);
    assert_eq!(text(&items[0], "state"), "running");
    assert_eq!(text(&items[0], "start_type"), "auto_delayed");
    assert!(!text(&items[0], "binary_path").contains("hunter2"));

    let ps = "\"Name\",\"ProcessId\",\"ExecutablePath\"\n\
\"vnpt-bridge.exe\",\"42\",\"C:\\x\\vnpt-bridge.exe\"\n\
\"worker.exe\",\"7\",\"C:\\SMILE\\bin\\worker.exe\"\n\
\"explorer.exe\",\"9\",\"C:\\Windows\\explorer.exe\"\n";
    let items = parse_processes_csv(ps);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].get("pid").and_then(Value::as_u64), Some(42));
}

#[test]
fn the_sql_server_is_read_from_either_dsn_style() {
    let h = os::host(
        "sqlserver://sa:pw@HOTEL-DB:1433/SQLEXPRESS?database=SMILE_FO",
        "b",
        "PC",
    );
    assert_eq!(text(&h, "sql_server"), "HOTEL-DB\\SQLEXPRESS");
    assert_eq!(text(&h, "sql_local"), "unknown");
    let h = os::host("Server=tcp:pc,1433;Database=x", "b", "pc");
    assert_eq!(text(&h, "sql_server"), "pc");
    assert_eq!(text(&h, "sql_local"), "yes");
    let h = os::host("", "b", "pc");
    assert_eq!(text(&h, "sql_local"), "unknown");
    assert!(h.get("sql_server").is_none());
    assert_eq!(sql_host_local("localhost", "x"), "yes");
    assert_eq!(sql_host_local("PC.lan", "pc"), "yes");
}

#[test]
fn config_values_keep_urls_and_vnpt_hosts_only() {
    assert_eq!(
        urls("call https://einv.vnpt.vn/ws?x=1 now, or http://a.b"),
        vec![
            "https://einv.vnpt.vn/ws?x=1".to_owned(),
            "http://a.b".to_owned()
        ]
    );
    assert_eq!(
        urls("host: einvoice.vnpt.vn:8443/svc ok"),
        vec!["einvoice.vnpt.vn:8443/svc".to_owned()]
    );
    assert!(urls("nothing here").is_empty());
    assert_eq!(
        urls("ws://user:pw@h/x"),
        vec!["ws://***:***@h/x".to_owned()]
    );
    assert!(is_secret_name("MatKhau") && is_secret_name("ApiKey") && !is_secret_name("Url"));
}

fn report() -> Report {
    Report {
        collected_at: "2026-12-04T00:00:00Z".into(),
        host: obj(r#"{"machine":"PC"}"#),
        ..Report::default()
    }
}

#[test]
fn the_summary_lists_suspects_or_says_none() {
    let mut r = report();
    assert_eq!(
        r.make_summary(),
        "no component matching vnpt/invoice/hddt/hoadon found"
    );
    r.services.items.push(obj(r#"{"name":"VnptSend","display_name":"x","state":"running","start_type":"auto","binary_path":"C:\\v.exe"}"#));
    r.services.items.push(obj(r#"{"name":"SmileOnly","display_name":"SMILE","state":"running","start_type":"auto","binary_path":"C:\\s.exe"}"#));
    r.processes
        .items
        .push(obj(r#"{"image":"hddt.exe","pid":5,"path":"C:\\h.exe"}"#));
    let s = r.make_summary();
    assert!(
        s.contains("service VnptSend (running, auto): C:\\v.exe"),
        "{s}"
    );
    assert!(s.contains("process hddt.exe pid 5 C:\\h.exe"), "{s}");
    assert!(!s.contains("SmileOnly"), "{s}");
}

#[test]
fn an_oversized_report_halves_its_longest_list_until_it_fits() {
    let mut r = report();
    for i in 0..400 {
        r.tasks.items.push(obj(&format!(
            r#"{{"task_name":"\\HDDT {i}","task_to_run":"{}"}}"#,
            "x".repeat(100)
        )));
    }
    r.services.items.push(obj(r#"{"name":"s"}"#));
    let body = r.encode(8 * 1024).expect("fits after cutting");
    assert!(body.len() <= 8 * 1024);
    assert!(r.truncated && r.tasks.truncated);
    assert!(r.tasks.items.len() < 400);
    assert_eq!(r.services.items.len(), 1, "the short list is untouched");
    let v = obj(&body);
    assert_eq!(
        v.get("version").and_then(Value::as_i64),
        Some(REPORT_VERSION)
    );
    assert_eq!(v.get("truncated").and_then(Value::as_bool), Some(true));
    assert!(v.pointer("/scheduled_tasks/truncated").is_some());
    assert_eq!(text(&v, "collected_at"), "2026-12-04T00:00:00Z");
}

#[test]
fn a_report_that_cannot_fit_is_an_error() {
    let mut r = report();
    assert!(r.encode(10).is_err());
}

type Rows = Result<Vec<Vec<String>>, String>;

/// A scripted SQL Server: answers by a fragment of the statement.
struct Fake(Vec<(&'static str, Rows)>);

impl Querier for Fake {
    fn query(&self, sql: &str, _args: &[(&str, &str)]) -> Result<Vec<Vec<String>>, String> {
        self.0
            .iter()
            .find(|(frag, _)| sql.contains(frag))
            .map(|(_, a)| a.clone())
            .unwrap_or_else(|| Ok(Vec::new()))
    }
}

fn row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_owned()).collect()
}

#[test]
fn sql_sections_fill_the_report_and_keep_errors_per_section() {
    let q = Fake(vec![
        (
            "SERVERPROPERTY('MachineName')",
            Ok(vec![row(&["SMILE_FO", "HOTEL", "15.0", "0"])]),
        ),
        (
            "msdb.dbo.sysjobs",
            Ok(vec![
                row(&[
                    "Nightly VNPT push",
                    "1",
                    "step",
                    "TSQL",
                    "exec p -pwd hunter2",
                    "1",
                    "20261201",
                ]),
                row(&[
                    "Breakfast report",
                    "1",
                    "step",
                    "TSQL",
                    "select 1",
                    "1",
                    "20261201",
                ]),
            ]),
        ),
        (
            "sys.dm_exec_sessions",
            Ok(vec![row(&["PC1", "SMILE.exe", "sa", "3"])]),
        ),
        (
            "INFORMATION_SCHEMA.COLUMNS c",
            Err("permission denied; password=hunter2".into()),
        ),
    ]);
    let mut r = report();
    collect_source(&mut r, &q, "FO,POS");
    assert_eq!(r.sql_servers.len(), 1);
    assert_eq!(text(&r.sql_servers[0], "view_server_state"), "no");
    assert_eq!(
        r.sql_jobs.items.len(),
        1,
        "a job matching only inside a word is dropped"
    );
    assert_eq!(text(&r.sql_jobs.items[0], "last_run_outcome"), "succeeded");
    assert!(!text(&r.sql_jobs.items[0], "command").contains("hunter2"));
    assert_eq!(r.sessions.items.len(), 1);
    assert!(
        r.sessions.error.contains("VIEW SERVER STATE"),
        "{}",
        r.sessions.error
    );
    assert!(
        r.config.error.starts_with("FO,POS: schema search:"),
        "{}",
        r.config.error
    );
    assert!(!r.config.error.contains("hunter2"));
}

#[test]
fn config_tables_are_read_only_when_small_and_never_their_secret_columns() {
    let q = Fake(vec![
        (
            "SERVERPROPERTY('MachineName')",
            Ok(vec![row(&["SMILE_FO", "HOTEL", "15.0", "1"])]),
        ),
        (
            "INFORMATION_SCHEMA.COLUMNS c",
            Ok(vec![
                row(&["dbo", "EInvoiceCfg", "Url", "nvarchar"]),
                row(&["dbo", "BillInvoice", "Url", "nvarchar"]),
                row(&["dbo", "BigInvoiceLog", "Url", "nvarchar"]),
            ]),
        ),
        ("sys.partitions", Ok(vec![row(&["3"])])),
        (
            "SELECT TOP (100) CAST(COLUMN_NAME",
            Ok(vec![row(&["Url"]), row(&["Password"])]),
        ),
        (
            "EXEC sp_executesql @q",
            Ok(vec![
                row(&["https://einv.vnpt.vn/ws"]),
                row(&["https://einv.vnpt.vn/ws"]),
            ]),
        ),
    ]);
    let mut r = report();
    collect_source(&mut r, &q, "FO");
    assert_eq!(
        r.config.items.len(),
        2,
        "BillInvoice is skipped as a data table; one table x two tables: {:?}",
        r.config.items
    );
    assert_eq!(text(&r.config.items[0], "value"), "https://einv.vnpt.vn/ws");
    assert_eq!(text(&r.config.items[0], "source"), "FO");
    assert!(
        r.config
            .items
            .iter()
            .all(|c| text(c, "column") != "Password")
    );
}
