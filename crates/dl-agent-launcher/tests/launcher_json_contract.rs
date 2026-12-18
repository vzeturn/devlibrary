//! RT-3936: the launcher.json the payload renders from the hub's `launcher` config section is
//! what this launcher reads, and the payload's reconcile replaces a file safely.

use std::fs;
use std::path::PathBuf;

use dl_agent::launcher_env::{self, Desired, Settings};
use dl_agent_launcher::config::LauncherConfig;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dl-ljc-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn same(c: &LauncherConfig, s: &Settings) -> bool {
    c.channel == s.channel
        && c.payload_updates == s.payload_updates
        && c.launcher_updates == s.launcher_updates
        && c.content_updates == s.content_updates
}

#[test]
fn every_rendered_wish_loads_through_the_launcher() {
    let d = dir("render");
    for channel in ["stable", "canary"] {
        for bits in 0u8..8 {
            let body = dl_json::json!({"launcher": {
                "payload_updates": bits & 1 != 0,
                "launcher_updates": bits & 2 != 0,
                "content_updates": bits & 4 != 0,
            }});
            let want = Desired::from_body(&body, channel, 40 + u64::from(bits)).unwrap();
            fs::write(d.join("launcher.json"), want.render()).unwrap();
            let loaded = LauncherConfig::load(&d).unwrap();
            assert!(
                same(&loaded, &want.settings),
                "{channel} {bits}: {loaded:?}"
            );
        }
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn reconcile_replaces_a_payload_off_file_and_keeps_prev() {
    let d = dir("replace");
    let old = "{\"channel\":\"canary\",\"payload_updates\":false}\n";
    fs::write(d.join("launcher.json"), old).unwrap();
    assert!(!LauncherConfig::load(&d).unwrap().payload_updates);
    let body = dl_json::json!({"launcher": {"payload_updates": true}});
    let want = Desired::from_body(&body, "canary", 12).unwrap();
    let r = launcher_env::reconcile(&d, &want).unwrap();
    assert!(r.written && r.needs_restart);
    let loaded = LauncherConfig::load(&d).unwrap();
    assert!(loaded.payload_updates && !loaded.launcher_updates && !loaded.content_updates);
    assert_eq!(loaded.channel, "canary");
    assert_eq!(
        fs::read_to_string(d.join("launcher.json.prev")).unwrap(),
        old
    );
    assert_eq!(launcher_env::read_state(&d).applied_version, Some(12));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn an_unwritable_dir_gives_an_error_not_a_panic() {
    let d = dir("unwritable");
    let plain = d.join("plain-file");
    fs::write(&plain, "x").unwrap();
    let body = dl_json::json!({"launcher": {}});
    let want = Desired::from_body(&body, "stable", 1).unwrap();
    assert!(launcher_env::reconcile(&plain, &want).is_err());
    let _ = fs::remove_dir_all(&d);
}
