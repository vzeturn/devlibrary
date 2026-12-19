//! The rollback trial end to end (PROTOCOL.md §6.6), as three process lives sharing one
//! install: the old build installs a `--fault probation` release, the fault build boots on
//! probation and is rolled back when probation ends, and the restored old build reports the
//! rollback to the hub. Only the service manager's restart between lives is not exercised
//! here (Windows SCM; see the crate README).

use dl_ed25519::SigningKey;

use super::tests::{agent, signed_manifest_on};
use super::*;
use crate::hub::tests_support::FakeHub;
use crate::identity::Identity;
use crate::store::testdir::TestDir;
use crate::supervisor::{Module, ModuleContext, ModuleState};
use crate::update::Pending;
use std::sync::Arc;
use std::time::Duration;

const HB: &str = r#"{"server_time": 0, "channel": "canary", "heartbeat_seconds": 60, "commands": [], "update_check": false}"#;

/// The same install started again as `version`, with `fault` compiled in.
fn restart_as(d: &TestDir, hub: &FakeHub, version: &str, fault: Option<&'static str>) -> Agent {
    let mut opts = Options::new(d.0.join("data"), d.0.join("bin").join("dl-agent"));
    let key = SigningKey::from_seed(&[7; 32]);
    let pk = dl_encoding::base64::STANDARD.encode(key.verifying_key().as_bytes());
    opts.trusted = TrustedKeys::new().with_key("rel-1", &pk).unwrap();
    opts.version = version.parse().unwrap();
    opts.fault = fault;
    let id = Identity::load(&opts.data_dir).unwrap();
    Agent::new(opts, id, Box::new(hub.clone()), Vec::new()).unwrap()
}

fn reports_seen(hub: &FakeHub) -> Vec<Value> {
    hub.seen()
        .into_iter()
        .filter(|s| s.url.ends_with("/v1/reports"))
        .flat_map(|s| {
            let v = dl_json::parse_slice(&s.body).unwrap();
            v["reports"].as_array().cloned().unwrap_or_default()
        })
        .collect()
}

#[test]
fn a_fault_release_is_installed_rolled_back_at_the_end_of_probation_and_reported() {
    let d = TestDir::new("rollback-trial");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    let fault_build = b"dl-agent 99.0.0 (fault build: probation)";

    // Life 1: the old build takes the release from the canary channel and restarts.
    let mut old = agent(&d, &hub, Vec::new());
    let old_version = old.opts.version.to_string();
    old.opts.fault = None;
    assert_eq!(old.boot().unwrap(), None);
    hub.push(200, &HB.replace("false}", "true}"))
        .push(200, &signed_manifest_on("canary", "99.0.0", fault_build, 7))
        .push(200, std::str::from_utf8(fault_build).unwrap());
    assert_eq!(old.step(1000), Some(Exit::Restart));
    old.supervisor.stop_all(STOP_WAIT);
    drop(old);
    let exe = d.0.join("bin").join("dl-agent");
    assert_eq!(std::fs::read(&exe).unwrap(), fault_build);
    assert_eq!(
        std::fs::read(d.0.join("bin/previous/dl-agent")).unwrap(),
        b"old"
    );

    // Life 2: the fault build boots on probation, links to the hub, and is never committed.
    let mut new = restart_as(&d, &hub, "99.0.0", Some(crate::fault::PROBATION));
    assert_eq!(new.boot().unwrap(), None);
    let until = new.update.pending.as_ref().unwrap().probation_until;
    assert!(until > 1001, "{until}");
    assert_eq!(new.step(1001), None);
    assert!(new.hub_ok);
    assert_eq!(new.step(until - 1), None);
    assert!(new.update.pending.is_some(), "a fault build never commits");
    assert_eq!(new.step(until), Some(Exit::Restart));
    new.supervisor.stop_all(STOP_WAIT);
    drop(new);
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        b"old",
        "previous binary restored"
    );

    // Life 3: the old build is back, forgets nothing and tells the hub.
    let mut back = restart_as(&d, &hub, &old_version, None);
    assert_eq!(back.boot().unwrap(), None);
    assert!(back.update.pending.is_none());
    assert_eq!(back.update.failed_versions(), ["99.0.0".parse().unwrap()]);
    let before = hub.seen().len();
    assert_eq!(back.step(until + 10), None);
    back.supervisor.stop_all(STOP_WAIT);
    let reports = reports_seen(&hub);
    let rolled = reports
        .iter()
        .find(|r| r["code"].as_str() == Some("update_rolled_back"))
        .unwrap_or_else(|| panic!("no rollback report in {reports:?}"));
    assert_eq!(rolled["command"].as_str(), Some("update.rollback"));
    assert!(
        rolled["message"]
            .as_str()
            .unwrap()
            .contains("DL_AGENT_FAULT=probation"),
        "{rolled:?}"
    );
    let heartbeat = hub.seen()[before..]
        .iter()
        .find(|s| s.url.ends_with("/v1/heartbeat"))
        .map(|s| dl_json::parse_slice(&s.body).unwrap())
        .unwrap();
    assert_eq!(heartbeat["version"].as_str(), Some(old_version.as_str()));
    assert_eq!(heartbeat["update"]["state"].as_str(), Some("rolled_back"));
}

/// Stays degraded with `why` until stopped, like `pms-site` reconnecting to its cloud.
struct Down(&'static str);

impl Module for Down {
    fn name(&self) -> &str {
        "pms-site"
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), crate::Error> {
        ctx.set_degraded(self.0);
        while !ctx.stop().wait_timeout(Duration::from_millis(10)) {}
        Ok(())
    }
}

const TIMEOUT: &str = "reconnecting for 639 s: get token: request: request timed out";

/// An agent on probation whose `pms-site` is degraded with `why`; `flaky` is the module's
/// pre-update baseline ([`Pending::net_flaky_before`]). Returns what probation does and
/// whether the update is still pending.
fn probation_with_down_module(
    name: &str,
    why: &'static str,
    flaky: &[&str],
) -> (Option<Exit>, bool) {
    probation_with_down_module_hub(name, why, flaky, true)
}

/// [`probation_with_down_module`] with the hub reached (`hub_ok`) or not yet.
fn probation_with_down_module_hub(
    name: &str,
    why: &'static str,
    flaky: &[&str],
    hub_ok: bool,
) -> (Option<Exit>, bool) {
    let d = TestDir::new(name);
    let hub = FakeHub::default();
    let mut a = agent(&d, &hub, vec![Arc::new(move || Box::new(Down(why)))]);
    a.opts.probation_seconds = 0;
    std::fs::create_dir_all(d.0.join("bin/previous")).unwrap();
    std::fs::write(d.0.join("bin/previous/dl-agent"), b"good").unwrap();
    a.update.pending = Some(Pending {
        version: a.opts.version.clone(),
        previous_version: "0.0.1".parse().unwrap(),
        probation_until: 500,
        boots: 1,
        unhealthy_before: Vec::new(),
        net_flaky_before: flaky.iter().map(|s| s.to_string()).collect(),
    });
    let end = std::time::Instant::now() + Duration::from_secs(3);
    let degraded = |a: &Agent| {
        a.supervisor
            .statuses()
            .iter()
            .any(|s| s.name == "pms-site" && s.state == ModuleState::Degraded)
    };
    // The built-in `sys` module starts on a tick too; on a loaded runner it can still be
    // `Starting` when only `pms-site` is degraded, and probation would not commit.
    let others_up = |a: &Agent| a.supervisor.all_running_except(&["pms-site".to_string()]);
    while !(degraded(&a) && others_up(&a)) && std::time::Instant::now() < end {
        a.supervisor.tick(&a.config.current);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(degraded(&a));
    assert!(others_up(&a), "the other modules never came up");
    a.hub_ok = hub_ok;
    let exit = a.watch_probation(now() + 1);
    let pending = a.update.pending.is_some();
    a.supervisor.stop_all(STOP_WAIT);
    (exit, pending)
}

#[test]
fn cloud_timeout_seen_before_the_update_neither_rolls_back_nor_blocks_commit() {
    // RT-2428: An Lâm's pms-site timed out on 1.4.35 too; 1.4.37 was rolled back 6 times for it.
    let (exit, pending) = probation_with_down_module("agent-netflaky", TIMEOUT, &["pms-site"]);
    assert_eq!(exit, None);
    assert!(!pending, "committed despite the flaky cloud link");
}

#[test]
fn cloud_timeout_not_in_the_baseline_is_excused_once_the_hub_was_reached() {
    // RT-2467: pda-sync newly ran on 1.4.42 (SQLite bundled), so it was in no baseline.
    let (exit, pending) = probation_with_down_module("agent-netnew", TIMEOUT, &[]);
    assert_eq!(exit, None);
    assert!(!pending, "rolled back or held for a site link timeout");
}

#[test]
fn cloud_timeout_not_in_the_baseline_rolls_back_while_the_hub_was_never_reached() {
    let (exit, _) = probation_with_down_module_hub("agent-netnohub", TIMEOUT, &[], false);
    assert_eq!(exit, Some(Exit::Restart));
}

#[test]
fn certificate_error_still_rolls_back_after_hub_contact() {
    let (exit, _) = probation_with_down_module(
        "agent-netcert",
        "get token: TLS certificate is not trusted",
        &[],
    );
    assert_eq!(exit, Some(Exit::Restart));
}

#[test]
fn other_failure_of_a_net_flaky_module_still_rolls_back() {
    let (exit, _) = probation_with_down_module(
        "agent-netother",
        "get token: TLS certificate is not trusted",
        &["pms-site"],
    );
    assert_eq!(exit, Some(Exit::Restart));
}
