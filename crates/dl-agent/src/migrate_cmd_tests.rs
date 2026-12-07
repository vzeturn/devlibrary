use std::cell::RefCell;
use std::collections::BTreeMap;

use dl_json::json;

use super::*;
use crate::store::testdir::TestDir;

type Seen = Vec<(Vec<String>, BTreeMap<String, String>)>;

struct FakeRunner {
    out: (Option<i32>, String),
    seen: RefCell<Seen>,
}

impl FakeRunner {
    fn new(code: Option<i32>, out: &str) -> FakeRunner {
        FakeRunner {
            out: (code, out.to_string()),
            seen: RefCell::default(),
        }
    }
}

impl ToolRunner for FakeRunner {
    fn run(
        &self,
        _: &Path,
        args: &[String],
        vars: &BTreeMap<String, String>,
    ) -> (Option<i32>, String) {
        self.seen.borrow_mut().push((args.to_vec(), vars.clone()));
        self.out.clone()
    }
}

fn cmd(args: Value) -> Command {
    Command {
        id: "c1".into(),
        kind: RUN.into(),
        module: None,
        args,
        expires_at: u64::MAX,
    }
}

/// A machine where every IIS site name is the folder `D:\iis\<name>`.
fn run_at(dir: &Path, c: &Command, r: &FakeRunner) -> (bool, String) {
    handle_run(dir, c, r, &|n: &str| Some(format!("D:\\iis\\{n}")))
}

const URL: &str = "https://hotel1.azolo.vn";

fn with_tool(name: &str) -> TestDir {
    let d = TestDir::new(name);
    std::fs::create_dir_all(d.0.join("tools")).unwrap();
    std::fs::write(d.0.join("tools/Migrate-Iis.ps1"), "param()").unwrap();
    d
}

#[test]
fn arguments_are_checked() {
    assert!(parse(&json!({"module": "nope", "site_ref": "a"})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "", "cloud_url": URL})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "-Evil", "cloud_url": URL})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "a\nb", "cloud_url": URL})).is_err());
    assert!(
        parse(
            &json!({"module": "arrival", "site_ref": "a", "cloud_url": URL, "env": {"PATH": "x"}})
        )
        .is_err()
    );
    let ok = parse(&json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL})).unwrap();
    assert!(ok.dry_run, "a missing dry_run is a dry run");
}

#[test]
fn dry_run_passes_the_flag_and_reports_counts_only() {
    let d = with_tool("migrate-dry");
    let r = FakeRunner::new(
        Some(0),
        "reading rows for Alice Nguyen, card 4111111111111111\n{\"state\":\"dry_run_ok\",\"counts\":{\"guests\":12,\"bad key!\":3,\"name\":\"Alice\"},\"rows\":[1,2]}",
    );
    let c = cmd(
        json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL, "dry_run": true, "env": {"DL_AGENT_ARRIVAL_CODE": "one-time-xyz"}}),
    );
    let (ok, out) = run_at(&d.0, &c, &r);
    assert!(ok);
    let seen = r.seen.borrow();
    assert_eq!(
        seen[0].0,
        [
            "-NonInteractive",
            "-CloudUrl",
            URL,
            "-SitePath",
            "D:\\iis\\Arrival",
            "-DryRun"
        ]
    );
    assert_eq!(seen[0].1["DL_AGENT_ARRIVAL_CODE"], "one-time-xyz");
    for leak in ["Alice", "4111", "one-time-xyz", "rows"] {
        assert!(!out.contains(leak), "leaked {leak}");
    }
    assert!(out.contains("\"guests\":12") && out.contains("dry_run_ok"));
    assert!(!out.contains("bad key"));
}

#[test]
fn a_real_run_has_no_dry_run_flag_and_a_failure_is_reported() {
    let d = with_tool("migrate-real");
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(
        json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL, "dry_run": false}),
    );
    let (ok, out) = run_at(&d.0, &c, &r);
    assert!(ok && out.contains("\"state\":\"done\""));
    assert_eq!(
        r.seen.borrow()[0].0,
        [
            "-NonInteractive",
            "-CloudUrl",
            URL,
            "-SitePath",
            "D:\\iis\\Arrival"
        ]
    );
    let bad = FakeRunner::new(Some(3), "");
    let (ok, out) = run_at(&d.0, &c, &bad);
    assert!(!ok && out.contains("failed"));
    let none = FakeRunner::new(None, "");
    assert!(!run_at(&d.0, &c, &none).0);
}

fn installed(dir: &Path) -> Vec<u8> {
    std::fs::read(dir.join("tools").join(MIGRATE_IIS_NAME)).unwrap()
}

#[test]
fn the_embedded_tool_is_the_product_script() {
    let text = String::from_utf8_lossy(MIGRATE_IIS);
    assert!(text.contains("MM_MIGRATION_RESULT=") && text.contains("Find-ArrivalSites"));
}

#[test]
fn a_missing_tool_is_installed_from_the_embedded_copy_and_run() {
    let d = TestDir::new("migrate-notool");
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL}));
    let (ok, out) = run_at(&d.0, &c, &r);
    assert!(ok, "{out}");
    assert_eq!(installed(&d.0), MIGRATE_IIS);
    assert_eq!(r.seen.borrow().len(), 1);
    assert!(!d.0.join("tools/Migrate-Iis.ps1.tmp").exists());
}

#[test]
fn a_different_tool_is_rewritten() {
    let d = with_tool("migrate-oldtool");
    assert!(install_tool(&d.0, MIGRATE_IIS).unwrap());
    assert_eq!(installed(&d.0), MIGRATE_IIS);
}

#[test]
fn an_equal_tool_is_left_alone() {
    let d = TestDir::new("migrate-sametool");
    assert!(install_tool(&d.0, MIGRATE_IIS).unwrap());
    let path = d.0.join("tools").join(MIGRATE_IIS_NAME);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        !install_tool(&d.0, MIGRATE_IIS).unwrap(),
        "equal bytes are not written"
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
    assert_eq!(installed(&d.0), MIGRATE_IIS);
}

#[test]
fn a_tool_that_cannot_be_installed_fails_without_running_anything() {
    let d = TestDir::new("migrate-noinstall");
    std::fs::write(d.0.join("tools"), "not a folder").unwrap();
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL}));
    let (ok, out) = run_at(&d.0, &c, &r);
    assert!(
        !ok && out.contains("not installed: could not install it: "),
        "{out}"
    );
    assert!(r.seen.borrow().is_empty());
}

#[test]
fn status_returns_state_and_counts_per_module() {
    let d = with_tool("migrate-status");
    let s0 = status(&d.0);
    assert_eq!(s0["modules"]["arrival"]["state"], "never_run");
    assert_eq!(s0["modules"]["pda-sync"]["state"], "never_run");
    let r = FakeRunner::new(
        Some(0),
        "{\"state\":\"done\",\"counts\":{\"guests\":7,\"bills\":2}}",
    );
    run_at(
        &d.0,
        &cmd(json!({"module": "arrival", "site_ref": "A", "cloud_url": URL, "dry_run": false})),
        &r,
    );
    let s = status(&d.0);
    assert_eq!(s["modules"]["arrival"]["state"], "done");
    assert_eq!(s["modules"]["arrival"]["counts"]["guests"], 7);
    assert_eq!(s["modules"]["arrival"]["counts"]["bills"], 2);
    assert_eq!(s["modules"]["pda-sync"]["state"], "never_run");
}

#[test]
fn pda_sync_dry_run_becomes_a_legacy_export_that_commits_nothing() {
    let dry = cmd(
        json!({"module": "pda-sync", "site_ref": "D:\\apps\\pda", "dry_run": true, "env": {"DL_AGENT_X": "s"}}),
    );
    let e = rewrite(&dry).unwrap();
    assert_eq!(
        (e.kind.as_str(), e.module.as_deref()),
        ("legacy.export", Some("pda-sync"))
    );
    assert_eq!(e.args["commit"], false);
    assert_eq!(e.args["site_root"], "D:\\apps\\pda");
    assert!(e.args.get("env").is_none() && e.args.get("take_offline").is_none());
    let real = cmd(json!({"module": "pda-sync", "site_ref": "D:\\apps\\pda", "dry_run": false}));
    assert_eq!(rewrite(&real).unwrap().args["commit"], true);
    assert!(
        rewrite(&cmd(
            json!({"module": "arrival", "site_ref": "a", "cloud_url": URL})
        ))
        .is_none()
    );
}

#[test]
fn sys_refuses_a_pda_sync_run_that_reaches_it() {
    let d = with_tool("migrate-pda");
    let r = FakeRunner::new(Some(0), "");
    let (ok, _) = run_at(
        &d.0,
        &cmd(json!({"module": "pda-sync", "site_ref": "x"})),
        &r,
    );
    assert!(!ok && r.seen.borrow().is_empty());
}

#[test]
fn a_dry_run_cannot_end_done_whatever_the_tool_says() {
    let d = with_tool("migrate-force");
    let r = FakeRunner::new(Some(0), "{\"state\":\"done\",\"counts\":{\"guests\":1}}");
    let c = cmd(json!({"module": "arrival", "site_ref": "A", "cloud_url": URL, "dry_run": true}));
    let (_, out) = run_at(&d.0, &c, &r);
    assert!(
        out.contains("dry_run_ok") && !out.contains("\"done\""),
        "{out}"
    );
}

#[test]
fn a_failed_status_write_is_reported() {
    let d = with_tool("migrate-nosave");
    std::fs::create_dir(d.0.join("migrate-status.json")).unwrap();
    let r = FakeRunner::new(Some(0), "");
    let (ok, out) = run_at(
        &d.0,
        &cmd(json!({"module": "arrival", "site_ref": "A", "cloud_url": URL})),
        &r,
    );
    assert!(ok && out.contains("\"status_saved\":false"));
}

/// The shared contract fixture (ADR 0014): what the hub delivers is what the tool gets.
#[test]
fn contract_fixture_hub_command_runs_the_tool_with_the_cloud_url_the_site_folder_and_the_token() {
    let fx = dl_json::parse(include_str!("../../../docs/contracts/migrate-run.json")).unwrap();
    let wire = &fx["hub_to_agent"];
    let d = with_tool("migrate-contract");
    let r = FakeRunner::new(Some(0), fx["tool_stdout"].as_str().unwrap());
    let mut c = cmd(wire["args"].clone());
    c.kind = wire["kind"].as_str().unwrap().to_string();
    assert!(
        wire.get("module").is_none(),
        "no command-level module: the agent routes it to sys"
    );
    let site = fx["agent_to_tool"]["site_path"]
        .as_str()
        .unwrap()
        .to_string();
    let site_ref = wire["args"]["site_ref"].as_str().unwrap().to_string();
    let (ok, out) = handle_run(&d.0, &c, &r, &|n: &str| {
        (n == site_ref).then(|| site.clone())
    });
    assert!(ok, "{out}");
    let seen = r.seen.borrow();
    let want_args: Vec<String> = fx["agent_to_tool"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(seen[0].0, want_args);
    let want_env: BTreeMap<String, String> = fx["agent_to_tool"]["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.to_string(), v.as_str().unwrap().to_string()))
        .collect();
    assert_eq!(seen[0].1, want_env);
    let result = dl_json::parse(&out).unwrap();
    assert_eq!(result["result"]["state"], fx["agent_result"]["state"]);
    assert_eq!(result["result"]["counts"], fx["agent_result"]["counts"]);
    let token = want_env["MM_MIGRATION_TOKEN"].as_str();
    assert!(!out.contains(token), "the token never comes back");
}

#[test]
fn arrival_needs_a_cloud_url_the_tool_accepts() {
    assert!(parse(&json!({"module": "arrival", "site_ref": "a"})).is_err());
    for bad in [
        "http://evil.example",
        "ftp://x",
        "https://a b",
        "https://a\nb",
        "-CloudUrl",
    ] {
        assert!(
            parse(&json!({"module": "arrival", "site_ref": "a", "cloud_url": bad})).is_err(),
            "{bad}"
        );
    }
    assert!(
        parse(&json!({"module": "arrival", "site_ref": "a", "cloud_url": "http://localhost:5000"}))
            .is_ok()
    );
    assert!(parse(&json!({"module": "pda-sync", "site_ref": "D:\\pda"})).is_ok());
}

#[test]
fn a_site_name_not_on_this_machine_runs_the_tool_without_site_path_and_a_folder_passes_as_it_is() {
    let d = with_tool("migrate-site");
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(json!({"module": "arrival", "site_ref": "MM-Arrival", "cloud_url": URL}));
    let (ok, out) = handle_run(&d.0, &c, &r, &|_: &str| None);
    assert!(ok, "{out}");
    assert_eq!(
        r.seen.borrow()[0].0,
        ["-NonInteractive", "-CloudUrl", URL, "-DryRun"],
        "the tool finds the site itself"
    );
    let c = cmd(json!({"module": "arrival", "site_ref": "D:\\old\\arrival", "cloud_url": URL}));
    let (ok, _) = handle_run(&d.0, &c, &r, &|_: &str| None);
    assert!(ok);
    assert_eq!(r.seen.borrow()[1].0[4], "D:\\old\\arrival");
}

#[test]
fn a_known_site_name_passes_its_folder_as_site_path() {
    let d = with_tool("migrate-known");
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(json!({"module": "arrival", "site_ref": "CheckInOnline", "cloud_url": URL}));
    let resolve = |n: &str| {
        n.eq_ignore_ascii_case("CheckInOnline")
            .then(|| "C:\\DataSystem\\IIS\\CheckInOnline".to_string())
    };
    let (ok, _) = handle_run(&d.0, &c, &r, &resolve);
    assert!(ok);
    assert_eq!(
        r.seen.borrow()[0].0,
        [
            "-NonInteractive",
            "-CloudUrl",
            URL,
            "-SitePath",
            "C:\\DataSystem\\IIS\\CheckInOnline",
            "-DryRun"
        ]
    );
}

#[test]
fn the_tools_own_failure_reaches_the_answer_scrubbed() {
    let d = with_tool("migrate-toolfail");
    let line = r#"MM_MIGRATION_RESULT={"schema":1,"status":"failed","exitCode":3,"counts":{},"error":"Old site not found. Folder of the old IIS site (the one holding wwwroot) (no answer: -NonInteractive)"}"#;
    let r = FakeRunner::new(
        Some(3),
        &format!("==> Looking for the old IIS site\n{line}"),
    );
    let c = cmd(json!({"module": "arrival", "site_ref": "MM-Arrival", "cloud_url": URL}));
    let (ok, out) = handle_run(&d.0, &c, &r, &|_: &str| None);
    assert!(!ok && out.contains("\"state\":\"failed\""), "{out}");
    assert!(out.contains("exit 3: old site folder not found"), "{out}");
    assert!(out.contains("Old site not found"), "{out}");
    // Exit 1 is any exception: its text is not passed on.
    let any = r#"MM_MIGRATION_RESULT={"status":"failed","exitCode":1,"error":"row Alice Nguyen"}"#;
    let r = FakeRunner::new(Some(1), any);
    let (ok, out) = handle_run(&d.0, &c, &r, &|_: &str| None);
    assert!(!ok && !out.contains("Alice"), "{out}");
    let long = format!(
        r#"MM_MIGRATION_RESULT={{"status":"failed","error":"{}"}}"#,
        "x".repeat(1000)
    );
    assert_eq!(tool_error(4, &long).unwrap().len(), 300);
}

#[test]
fn hub_variables_map_to_the_names_the_tool_reads() {
    let mut v = BTreeMap::new();
    v.insert("DL_AGENT_MIGRATION_TOKEN".to_string(), "t".to_string());
    v.insert(
        "DL_AGENT_MIGRATION_CONNECTION_STRING".to_string(),
        "c".to_string(),
    );
    v.insert("DL_AGENT_OTHER".to_string(), "o".to_string());
    let m = tool_vars(&v);
    assert_eq!(m["MM_MIGRATION_TOKEN"], "t");
    assert_eq!(m["MM_MIGRATION_CONNECTION_STRING"], "c");
    assert_eq!(m["DL_AGENT_OTHER"], "o");
    assert!(!m.contains_key("DL_AGENT_MIGRATION_TOKEN"));
}

#[test]
fn the_migrate_iis_result_line_is_read_and_its_status_mapped() {
    let (s, c) = summarize(
        "x\nMM_MIGRATION_RESULT={\"status\":\"ok\",\"counts\":{\"filesSent\":4,\"email\":false}}\n",
    );
    assert_eq!(s.as_deref(), Some("done"));
    assert_eq!((c["filesSent"], c["email"]), (4, 0));
    assert_eq!(
        summarize("MM_MIGRATION_RESULT={\"status\":\"failed\"}")
            .0
            .as_deref(),
        Some("failed")
    );
    assert_eq!(summarize("MM_MIGRATION_RESULT=not json").0, None);
}

#[test]
fn percent_variables_of_an_iis_folder_are_expanded() {
    let home = std::env::var("PATH").unwrap_or_default();
    assert_eq!(expand_vars("%PATH%\\x"), format!("{home}\\x"));
    assert_eq!(
        expand_vars("%DL_AGENT_NO_SUCH_VAR%\\x"),
        "%DL_AGENT_NO_SUCH_VAR%\\x"
    );
    assert_eq!(expand_vars("50% off"), "50% off");
}

#[cfg(unix)]
fn sh(script: &str) -> Process {
    let mut p = Process::new("sh");
    p.args(["-c", script]);
    p
}

#[cfg(unix)]
#[test]
fn a_tool_printing_more_than_a_pipe_holds_does_not_hang_and_keeps_the_tail() {
    // 3 MB of output (a pipe holds 64 KB) then the result line; capped at 1 MB.
    let (code, out) = run_capped(
        sh("head -c 3000000 /dev/zero | tr '\\0' x; echo; echo MM_MIGRATION_RESULT={}"),
        Duration::from_secs(60),
        1 << 20,
    );
    assert_eq!(code, Some(0));
    assert!(out.len() <= 1 << 20);
    assert!(out.trim_end().ends_with("MM_MIGRATION_RESULT={}"));
}

#[cfg(unix)]
#[test]
fn a_tool_past_its_timeout_is_killed_and_reports_no_code() {
    let t = Instant::now();
    let (code, _) = run_capped(sh("sleep 30"), Duration::from_millis(300), OUTPUT_CAP);
    assert_eq!(code, None);
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn a_tool_past_its_timeout_still_returns_what_it_printed() {
    let (code, out) = run_capped(
        sh("echo '==> Connecting to the database of the old installation'; sleep 30"),
        Duration::from_millis(500),
        OUTPUT_CAP,
    );
    assert_eq!(code, None);
    assert!(out.contains("Connecting to the database"), "{out:?}");
}

#[test]
fn a_timed_out_dry_run_names_the_last_step_the_tool_reached() {
    let d = with_tool("migrate-dry-timeout-step");
    let c =
        cmd(json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL, "dry_run": true}));
    let r = FakeRunner::new(
        None,
        "==> Looking for the old IIS site\n    Site folder: D:\\x\n==> Connecting to the database of the old installation\n    secret row data",
    );
    let (ok, out) = run_at(&d.0, &c, &r);
    assert!(!ok && out.contains("dry_run_timeout"), "{out}");
    assert!(out.contains("last step: connecting_database"), "{out}");
    assert!(
        !out.contains("secret row data") && !out.contains("D:"),
        "{out}"
    );
}

#[test]
fn step_names_are_fixed_words() {
    assert_eq!(
        last_step("==> Reading the old configuration\n"),
        Some("reading_configuration")
    );
    assert_eq!(last_step("==> Something new\n"), Some("unknown"));
    assert_eq!(last_step("nothing\n"), None);
}

#[test]
fn a_dry_run_that_times_out_ends_failed_with_dry_run_timeout() {
    let d = with_tool("migrate-dry-timeout");
    let c =
        cmd(json!({"module": "arrival", "site_ref": "Arrival", "cloud_url": URL, "dry_run": true}));
    let (ok, out) = run_at(&d.0, &c, &FakeRunner::new(None, ""));
    assert!(
        !ok && out.contains("dry_run_timeout") && out.contains("failed"),
        "{out}"
    );
}
