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

fn with_tool(name: &str) -> TestDir {
    let d = TestDir::new(name);
    std::fs::create_dir_all(d.0.join("tools")).unwrap();
    std::fs::write(d.0.join("tools/Migrate-Iis.ps1"), "param()").unwrap();
    d
}

#[test]
fn arguments_are_checked() {
    assert!(parse(&json!({"module": "nope", "site_ref": "a"})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": ""})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "-Evil"})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "a\nb"})).is_err());
    assert!(parse(&json!({"module": "arrival", "site_ref": "a", "env": {"PATH": "x"}})).is_err());
    let ok = parse(&json!({"module": "arrival", "site_ref": "Arrival"})).unwrap();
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
        json!({"module": "arrival", "site_ref": "Arrival", "dry_run": true, "env": {"DL_AGENT_ARRIVAL_CODE": "one-time-xyz"}}),
    );
    let (ok, out) = handle_run(&d.0, &c, &r);
    assert!(ok);
    let seen = r.seen.borrow();
    assert_eq!(seen[0].0, ["-Site", "Arrival", "-DryRun"]);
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
    let c = cmd(json!({"module": "arrival", "site_ref": "Arrival", "dry_run": false}));
    let (ok, out) = handle_run(&d.0, &c, &r);
    assert!(ok && out.contains("\"state\":\"done\""));
    assert_eq!(r.seen.borrow()[0].0, ["-Site", "Arrival"]);
    let bad = FakeRunner::new(Some(3), "");
    let (ok, out) = handle_run(&d.0, &c, &bad);
    assert!(!ok && out.contains("failed"));
    let none = FakeRunner::new(None, "");
    assert!(!handle_run(&d.0, &c, &none).0);
}

#[test]
fn a_missing_tool_fails_without_running_anything() {
    let d = TestDir::new("migrate-notool");
    let r = FakeRunner::new(Some(0), "");
    let c = cmd(json!({"module": "arrival", "site_ref": "Arrival"}));
    let (ok, out) = handle_run(&d.0, &c, &r);
    assert!(!ok && out.contains("not installed"));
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
    handle_run(
        &d.0,
        &cmd(json!({"module": "arrival", "site_ref": "A", "dry_run": false})),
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
    assert!(rewrite(&cmd(json!({"module": "arrival", "site_ref": "a"}))).is_none());
}

#[test]
fn sys_refuses_a_pda_sync_run_that_reaches_it() {
    let d = with_tool("migrate-pda");
    let r = FakeRunner::new(Some(0), "");
    let (ok, _) = handle_run(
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
    let c = cmd(json!({"module": "arrival", "site_ref": "A", "dry_run": true}));
    let (_, out) = handle_run(&d.0, &c, &r);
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
    let (ok, out) = handle_run(
        &d.0,
        &cmd(json!({"module": "arrival", "site_ref": "A"})),
        &r,
    );
    assert!(ok && out.contains("\"status_saved\":false"));
}
