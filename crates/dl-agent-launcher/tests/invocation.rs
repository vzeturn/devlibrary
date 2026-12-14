//! Which 1.x command lines reach which part of the launcher (ADR 0016).

use dl_agent_launcher::invocation::{Invocation, classify};

fn of(line: &str) -> Invocation {
    let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    classify(&args)
}

#[test]
fn only_the_service_verb_supervises() {
    for line in ["", "run --data d", "run", "--data d"] {
        assert_eq!(of(line), Invocation::Supervise, "{line:?}");
    }
}

#[test]
fn the_restart_helper_of_1x_is_its_own_start() {
    assert_eq!(of("relaunch --data d"), Invocation::Relaunch);
}

#[test]
fn the_other_1x_verbs_go_to_the_payload() {
    for line in [
        "watchdog --data d",
        "status --data d",
        "selftest --data d",
        "uninstall --purge",
        "--version",
        "--help",
    ] {
        assert_eq!(of(line), Invocation::Payload, "{line:?}");
    }
}
