//! RT-3936: the agent keeps launcher.json in line with the hub's `launcher` section.

use std::sync::Arc;
use std::time::Duration;

use super::LauncherHook;
use crate::agent::tests::{agent, wait_running};
use crate::agent::*;
use crate::hub::tests_support::FakeHub;
use crate::launcher_env::{LAUNCHER_JSON, LAUNCHER_JSON_PREV, LAUNCHER_VERSION_VAR};
use crate::store::testdir::TestDir;
use crate::supervisor::{Module, ModuleContext};

/// A module that runs until stopped, so that a restart of it would show in its count.
struct Idle;

impl Module for Idle {
    fn name(&self) -> &str {
        "idle"
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        ctx.set_running("ok");
        while !ctx.stop().wait_timeout(Duration::from_millis(2)) {}
        Ok(())
    }
}

/// An agent that sees the launcher's variables, as under launcher 2.x.
fn launched(d: &TestDir, hub: &FakeHub) -> Agent {
    *hub.default.lock().unwrap() = Some((200, "{}".into()));
    let mut a = agent(d, hub, vec![Arc::new(|| Box::new(Idle))]);
    a.launcher = LauncherHook::new(Box::new(|k| {
        (k == LAUNCHER_VERSION_VAR).then(|| "2.0.0".to_string())
    }));
    wait_running(&mut a);
    a
}

fn beat(hub: &FakeHub, version: u64, launcher: Option<Value>) {
    let mut body = json!({"modules": {"idle": {"x": 1}}});
    if let (Some(l), Some(map)) = (launcher, body.as_object_mut()) {
        map.insert("launcher", l);
    }
    let hb = json!({"server_time": 0, "channel": "stable", "heartbeat_seconds": 60,
        "config": {"version": version, "body": body}, "commands": [], "update_check": false});
    hub.push(200, &dl_json::to_string(&hb));
}

fn file(a: &Agent, name: &str) -> Option<String> {
    std::fs::read_to_string(a.opts.data_dir.join(name)).ok()
}

fn last_heartbeat(hub: &FakeHub) -> Value {
    let seen = hub.seen();
    let hb = seen
        .iter()
        .rev()
        .find(|s| s.url.ends_with("/heartbeat"))
        .unwrap();
    dl_json::parse_slice(&hb.body).unwrap()
}

fn run(a: &mut Agent, id: &str, kind: &str) -> (bool, Value) {
    let cmd = Command::from_json(&json!({"id": id, "kind": kind})).unwrap();
    assert!(cmd.is_built_in());
    assert_eq!(a.run_command(cmd, 1000), None);
    let mut out = a.outbox.take();
    if out.is_empty() {
        // apply_config flushed its answer to the hub before the restart.
        return (true, Value::Null);
    }
    assert_eq!(out.len(), 1);
    let r = out.remove(0);
    (r.ok, dl_json::parse(&r.output).unwrap())
}

#[test]
fn apply_config_and_launcher_state_are_built_in() {
    for k in ["apply_config", "launcher_state"] {
        assert!(crate::command::BUILT_IN.contains(&k), "{k}");
    }
}

#[test]
fn a_failed_launcher_restart_is_tried_again_next_beat() {
    let d = TestDir::new("launcher-restart-fails");
    let hub = FakeHub::default();
    let mut a = launched(&d, &hub);
    a.launcher.fail_restart = true;
    beat(&hub, 1, Some(json!({"payload_updates": true})));
    assert_eq!(a.step(1000), None);
    assert_eq!(a.launcher.restarts, 1);
    a.launcher.fail_restart = false;
    beat(&hub, 1, Some(json!({"payload_updates": true})));
    assert_eq!(a.step(1100), None);
    assert_eq!(a.launcher.restarts, 2, "same digest, retried");
    beat(&hub, 1, Some(json!({"payload_updates": true})));
    assert_eq!(a.step(1200), None);
    assert_eq!(a.launcher.restarts, 2, "done once it worked");
}

#[test]
fn a_launcher_change_restarts_the_launcher_once_and_no_module() {
    let d = TestDir::new("launcher-change");
    let hub = FakeHub::default();
    let mut a = launched(&d, &hub);
    beat(&hub, 1, Some(json!({"payload_updates": true})));
    assert_eq!(a.step(1000), None);
    let first = file(&a, LAUNCHER_JSON).unwrap();
    assert!(first.contains("\"payload_updates\":true"), "{first}");
    assert!(first.contains("\"launcher_updates\":false"), "{first}");
    assert_eq!(a.launcher.restarts, 1);
    let modules = a.supervisor.restart_counts();

    beat(&hub, 2, Some(json!({"payload_updates": false})));
    assert_eq!(a.step(1100), None);
    assert!(
        file(&a, LAUNCHER_JSON)
            .unwrap()
            .contains("\"payload_updates\":false")
    );
    assert_eq!(file(&a, LAUNCHER_JSON_PREV).unwrap(), first);
    assert_eq!(a.launcher.restarts, 2);
    assert_eq!(
        a.supervisor.restart_counts(),
        modules,
        "a launcher change restarts no module"
    );

    // The same config again: nothing written, no restart.
    let second = file(&a, LAUNCHER_JSON).unwrap();
    let stamp = std::fs::metadata(a.opts.data_dir.join(LAUNCHER_JSON))
        .unwrap()
        .modified()
        .unwrap();
    beat(&hub, 2, Some(json!({"payload_updates": false})));
    assert_eq!(a.step(1200), None);
    assert_eq!(file(&a, LAUNCHER_JSON).unwrap(), second);
    let again = std::fs::metadata(a.opts.data_dir.join(LAUNCHER_JSON))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(again, stamp);
    assert_eq!(file(&a, LAUNCHER_JSON_PREV).unwrap(), first);
    assert_eq!(a.launcher.restarts, 2);
    let cfg = &last_heartbeat(&hub)["launcher_cfg"];
    assert_eq!(cfg["state"], "ok");
    assert_eq!(cfg["applied_version"], 2);
    assert_eq!(cfg["payload_updates"], false);
    assert_eq!(cfg["launcher_updates"], false);
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn the_restart_cap_holds_in_the_agent() {
    let d = TestDir::new("launcher-cap");
    let hub = FakeHub::default();
    let mut a = launched(&d, &hub);
    // Beats 100 s apart (the hub asks for one a minute); v1 matches the defaults.
    for v in 1..=5u64 {
        beat(&hub, v, Some(json!({"payload_updates": v % 2 == 0})));
        assert_eq!(a.step(1000 + 100 * v), None);
    }
    assert_eq!(a.launcher.restarts, 3);
    beat(&hub, 5, Some(json!({"payload_updates": false})));
    assert_eq!(a.step(1600), None);
    assert_eq!(
        last_heartbeat(&hub)["launcher_cfg"]["state"],
        "restart_capped"
    );
    // An hour after the first restart (v2 at 1200) the waiting one goes.
    beat(&hub, 5, Some(json!({"payload_updates": false})));
    assert_eq!(a.step(1200 + 3600), None);
    assert_eq!(a.launcher.restarts, 4);
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn an_old_hub_without_the_section_leaves_the_file_alone() {
    let d = TestDir::new("launcher-old-hub");
    let hub = FakeHub::default();
    let mut a = launched(&d, &hub);
    let own = "{\"channel\":\"stable\",\"payload_updates\":false}\n";
    std::fs::write(a.opts.data_dir.join(LAUNCHER_JSON), own).unwrap();
    beat(&hub, 1, None);
    assert_eq!(a.step(1000), None);
    assert_eq!(file(&a, LAUNCHER_JSON).unwrap(), own);
    assert!(file(&a, LAUNCHER_JSON_PREV).is_none());
    assert_eq!(a.launcher.restarts, 0);
    assert_eq!(last_heartbeat(&hub)["launcher_cfg"]["state"], "unmanaged");
    let (ok, out) = run(&mut a, "c1", "apply_config");
    assert!(ok);
    assert_eq!(out["written"], false);
    assert_eq!(out["restarted"], false);
    assert_eq!(file(&a, LAUNCHER_JSON).unwrap(), own);
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn apply_config_writes_once_and_launcher_state_reports_it() {
    let d = TestDir::new("launcher-apply");
    let hub = FakeHub::default();
    let mut a = launched(&d, &hub);
    let body = json!({"modules": {"idle": {"x": 1}}, "launcher": {"content_updates": true}});
    a.config
        .apply(RemoteConfig { version: 7, body }, 1000)
        .unwrap();
    let (ok, _) = run(&mut a, "c1", "apply_config");
    assert!(ok);
    assert_eq!(a.launcher.restarts, 1);
    let sent = hub.seen();
    let posted = sent
        .iter()
        .find(|s| s.url.contains("/v1/commands/"))
        .unwrap();
    let posted = dl_json::parse_slice(&posted.body).unwrap();
    assert_eq!(posted["ok"], true);
    let text = file(&a, LAUNCHER_JSON).unwrap();
    assert!(text.contains("\"content_updates\":true"), "{text}");
    assert!(text.contains("\"launcher_updates\":false"), "{text}");

    let (ok, out) = run(&mut a, "c2", "apply_config");
    assert!(ok);
    assert_eq!(out["written"], false);
    assert_eq!(out["restarted"], false);
    assert_eq!(out["state"], "ok");
    assert_eq!(a.launcher.restarts, 1);

    let (ok, out) = run(&mut a, "c3", "launcher_state");
    assert!(ok);
    assert_eq!(out["launcher_cfg"]["applied_version"], 7);
    assert_eq!(out["launcher_cfg"]["content_updates"], true);
    assert_eq!(out["config_version"], 7);
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn a_host_without_a_launcher_answers_no_launcher() {
    let d = TestDir::new("launcher-none");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, "{}".into()));
    let mut a = agent(&d, &hub, vec![]);
    beat(
        &hub,
        1,
        Some(json!({"payload_updates": true, "launcher_updates": true})),
    );
    assert_eq!(a.step(1000), None);
    assert!(file(&a, LAUNCHER_JSON).is_none());
    assert_eq!(last_heartbeat(&hub)["launcher_cfg"]["state"], "no_launcher");
    let (ok, out) = run(&mut a, "c1", "apply_config");
    assert!(ok);
    assert_eq!(out["state"], "no_launcher");
    assert_eq!(out["restarted"], false);
    let (ok, out) = run(&mut a, "c2", "launcher_state");
    assert!(ok);
    assert_eq!(out["launcher_cfg"]["state"], "no_launcher");
    assert!(file(&a, LAUNCHER_JSON).is_none());
    a.supervisor.stop_all(STOP_WAIT);
}
