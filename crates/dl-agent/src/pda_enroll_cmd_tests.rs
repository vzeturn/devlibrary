//! Tests of `pda.enroll` (RT-2172), with the shared contract fixture.

use super::*;
use std::cell::RefCell;

const FIXTURE: &str = include_str!("../../../docs/contracts/pda-enroll.json");
const CODE: &str = "PDA-ONE-TIME-7731";

fn fx() -> Value {
    dl_json::parse(FIXTURE).unwrap()
}

/// A fake remote attach hook: records the arguments, answers `(ok, output)`.
struct Hook {
    seen: RefCell<Vec<Value>>,
    ok: bool,
    output: String,
}

impl Hook {
    fn new(ok: bool, output: &str) -> Hook {
        Hook {
            seen: RefCell::new(Vec::new()),
            ok,
            output: output.to_string(),
        }
    }
    fn run(&self, args: &Value) -> (bool, String) {
        let (ok, out) = (self.ok, self.output.clone());
        self.seen.borrow_mut().push(args.clone());
        (ok, out)
    }
}

fn result_of(out: &str) -> Value {
    dl_json::parse(out).unwrap_or_else(|e| panic!("{e}: {out}"))
}

#[test]
fn contract_fixture_hub_command_runs_the_tool_with_the_url_and_the_code_in_its_variable_only() {
    let fx = fx();
    let wire = &fx["hub_to_agent"];
    assert_eq!(wire["kind"].as_str(), Some(KIND));
    let case = &fx["cases"][0];
    let hook = Hook::new(true, case["tool_output"].as_str().unwrap());
    let (ok, out) = handle(&wire["args"], &|a| hook.run(a));
    assert!(ok, "{out}");
    let seen = hook.seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0], fx["agent_to_tool"]);
    let r = result_of(&out);
    assert_eq!(r["module"].as_str(), Some(MODULE));
    assert_eq!(r["result"], case["agent_result"]);
    let code = wire["args"]["env"][CODE_VAR].as_str().unwrap();
    assert!(!out.contains(code), "the code never comes back");
    assert!(!seen[0]["argv"].to_string().contains(code), "never in argv");
}

#[test]
fn contract_fixture_cases_reduce_the_tool_output_to_a_state_and_codes() {
    let fx = fx();
    let code = fx["hub_to_agent"]["args"]["env"][CODE_VAR]
        .as_str()
        .unwrap()
        .to_string();
    for case in fx["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dry_run = case["dry_run"].as_bool().unwrap();
        let mut args = fx["hub_to_agent"]["args"].clone();
        if let Value::Object(m) = &mut args {
            m.insert("dry_run", dry_run);
        }
        let hook = Hook::new(
            case["tool_ok"].as_bool().unwrap(),
            case["tool_output"].as_str().unwrap(),
        );
        let (ok, out) = handle(&args, &|a| hook.run(a));
        let r = result_of(&out);
        assert_eq!(r["result"], case["agent_result"], "{name}");
        let state = r["result"]["state"].as_str().unwrap();
        assert!(STATES.contains(&state), "{name}");
        assert_eq!(ok, state == "enrolled" || state == "preflight_ok", "{name}");
        assert!(!out.contains(&code), "{name}: the code never comes back");
        let seen = hook.seen.borrow();
        let vars = seen[0]["env"].as_object().unwrap();
        assert_eq!(
            vars.is_empty(),
            dry_run,
            "{name}: a dry run never gets the code"
        );
        assert_eq!(
            seen[0]["argv"].to_string().contains("--dry-run"),
            dry_run,
            "{name}"
        );
    }
}

#[test]
fn the_code_is_never_in_the_answer_the_debug_text_or_a_refusal() {
    let args = json!({"url": "https://pda.example", "dry_run": false, "env": {CODE_VAR: CODE}});
    let req = parse(&args).unwrap();
    assert!(req.has_code());
    assert!(!format!("{req:?}").contains(CODE));
    // A tool that prints the code, even as a bracketed code, never gets it into the answer.
    let shaped = "PDAONETIME7731";
    let args2 = json!({"url": "https://pda.example", "dry_run": false, "env": {CODE_VAR: shaped}});
    let output = format!("exit 1\n[{shaped}] echoed\n[{CODE}] echoed\n");
    let hook = Hook::new(false, &output);
    let (ok, out) = handle(&args2, &|a| hook.run(a));
    assert!(!ok);
    assert!(!out.contains(shaped) && !out.contains(CODE), "{out}");
    assert_eq!(result_of(&out)["result"]["codes"], json!([ENROLL_FAILED]));
    // Refused arguments never repeat a value.
    for bad in [
        json!({"url": CODE, "dry_run": false, "env": {CODE_VAR: CODE}}),
        json!({"url": "https://pda.example", "dry_run": false, "env": {"DL_AGENT_OTHER": CODE}}),
        json!({"url": "https://pda.example", "dry_run": CODE, "env": {CODE_VAR: CODE}}),
    ] {
        let hook = Hook::new(true, "");
        let (ok, out) = handle(&bad, &|a| hook.run(a));
        assert!(!ok && !out.contains(CODE), "{out}");
        assert!(
            hook.seen.borrow().is_empty(),
            "a refused command runs nothing"
        );
        assert_eq!(result_of(&out)["result"]["codes"], json!([BAD_ARGUMENTS]));
    }
}

#[test]
fn parse_defaults_to_a_dry_run_and_checks_every_argument() {
    let dry = parse(&json!({"url": "https://pda.example"})).unwrap();
    assert!(dry.dry_run && !dry.sql_admin_saved && !dry.has_code());
    assert_eq!(
        dry.argv(),
        vec!["--url", "https://pda.example", "--dry-run"]
    );
    assert!(dry.tool_vars().is_empty());
    let saved = parse(&json!({"url": "http://localhost:5000", "dry_run": true, "sql_admin_saved": true, "env": {CODE_VAR: CODE}})).unwrap();
    assert_eq!(
        saved.argv(),
        vec![
            "--url",
            "http://localhost:5000",
            "--dry-run",
            "--sql-admin-saved"
        ]
    );
    assert!(
        saved.tool_vars().is_empty(),
        "a dry run never hands the code to the tool"
    );
    let real =
        parse(&json!({"url": "https://pda.example", "dry_run": false, "env": {CODE_VAR: CODE}}))
            .unwrap();
    assert_eq!(
        real.tool_vars().get(CODE_VAR).map(String::as_str),
        Some(CODE)
    );
    for bad in [
        json!({}),
        json!({"url": "http://evil.example"}),
        json!({"url": "https://a b"}),
        json!({"url": "https://a\nb"}),
        json!({"url": "--url"}),
        json!({"url": "https://pda.example", "dry_run": "no"}),
        json!({"url": "https://pda.example", "sql_admin_saved": 1}),
        json!({"url": "https://pda.example", "dry_run": false}),
        json!({"url": "https://pda.example", "env": []}),
        json!({"url": "https://pda.example", "env": {CODE_VAR: "a\nb"}}),
        json!({"url": "https://pda.example", "env": {CODE_VAR: " "}}),
        json!({"url": "https://pda.example", "env": {"PATH": "C:\\evil"}}),
    ] {
        assert!(parse(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn summarize_reads_verdicts_refusals_and_a_tool_that_never_ran() {
    let s = |dry, ok, text: &str| summarize(dry, ok, text, None);
    assert_eq!(s(true, true, "PREFLIGHT OK"), ("preflight_ok", vec![]));
    assert_eq!(
        s(
            true,
            false,
            "  [SQL_WINDOWS_AUTH_ONLY] x\n  [SQL_SERVER_TOO_OLD] y\nPREFLIGHT FAILED: SQL_WINDOWS_AUTH_ONLY, SQL_SERVER_TOO_OLD"
        ),
        (
            "preflight_failed",
            vec![
                "SQL_WINDOWS_AUTH_ONLY".to_string(),
                "SQL_SERVER_TOO_OLD".to_string()
            ]
        )
    );
    // "Enrolled" counts only for a real run that exited 0.
    assert_eq!(s(false, false, "Enrolled as agent x.").0, "failed");
    assert_eq!(s(true, true, "Enrolled as agent x.").0, "failed");
    // Indented findings are not refusals; an unnamed failure is ENROLL_FAILED.
    assert_eq!(
        s(
            false,
            false,
            "  [CLOCK_SKEW_UNKNOWN] w\nattach: this build has no tool pda-enroll"
        ),
        ("failed", vec![ENROLL_FAILED.to_string()])
    );
    assert_eq!(
        s(
            false,
            false,
            "[BAD_ARGUMENTS] --url is missing\n[BAD_ARGUMENTS] again\n[lower] x"
        ),
        ("failed", vec!["BAD_ARGUMENTS".to_string()])
    );
    assert_eq!(s(false, false, "stopped after 600 s").0, "failed");
}

#[test]
fn codes_are_upper_case_words() {
    for ok in ["SQL_WINDOWS_AUTH_ONLY", "ENROLL_FAILED", "E42"] {
        assert!(is_code(ok), "{ok}");
    }
    for bad in [
        "",
        "AB",
        "sql_x",
        "_X",
        "1AB",
        "A-B",
        "A B",
        &"A".repeat(65),
    ] {
        assert!(!is_code(bad), "{bad}");
    }
}
