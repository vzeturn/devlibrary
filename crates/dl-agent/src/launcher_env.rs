//! What the 2.x launcher tells its payload child (ADR 0016), so that the payload's heartbeat
//! reports the launcher and payload versions. A 1.x service has neither variable.

use std::path::{Path, PathBuf};

use crate::Version;

/// Environment variable with the running launcher's version.
pub const LAUNCHER_VERSION_VAR: &str = "DL_LAUNCHER_VERSION";
/// Environment variable with the store version of the running payload.
pub const PAYLOAD_VERSION_VAR: &str = "DL_PAYLOAD_VERSION";

/// Environment variable with the launcher's exe path: the one the service and its watchdog
/// task must name, not the versioned payload file.
pub const LAUNCHER_EXE_VAR: &str = "DL_LAUNCHER_EXE";

/// The exe to register with the system: the launcher when it started this process.
pub fn service_exe(current: PathBuf, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    env(LAUNCHER_EXE_VAR)
        .filter(|v| !v.is_empty())
        .map_or(current, PathBuf::from)
}

/// The bytes every launcher exe carries (`dl_agent_launcher::mark::LAUNCHER_MARK`; a test in
/// that crate pins the two together). Built at run time so that this exe does not contain them.
pub fn launcher_mark() -> Vec<u8> {
    // Two literals were merged into one contiguous string by the linker (RT-3075), so the bytes
    // are stored XOR-masked and unmasked through black_box.
    const KEY: u8 = 0x5a;
    const MASKED: [u8; 22] = {
        let plain = *b"DL-LAUNCHER-EXE-MARK/1"; // const-evaluated: not stored unmasked
        let mut out = [0u8; 22];
        let mut i = 0;
        while i < 22 {
            out[i] = plain[i] ^ KEY;
            i += 1;
        }
        out
    };
    let key = std::hint::black_box(KEY);
    std::hint::black_box(&MASKED)
        .iter()
        .map(|b| b ^ key)
        .collect()
}

/// Whether `bytes` is a launcher exe (the migration release), which must never be installed as
/// the payload of a host that already runs under a launcher.
pub fn is_launcher_exe(bytes: &[u8]) -> bool {
    let mark = launcher_mark();
    bytes.windows(mark.len()).any(|w| w == mark.as_slice())
}

/// Set to `1` when the launcher itself installs payload releases.
pub const PAYLOAD_UPDATES_VAR: &str = "DL_LAUNCHER_PAYLOAD_UPDATES";

/// Whether the launcher owns payload updates. The payload is the 1.x agent, whose own
/// updater reads the same release line: left on, it would replace `payload.bin` inside the
/// launcher's version store (RT-3075).
pub fn launcher_updates_payload(env: impl Fn(&str) -> Option<String>) -> bool {
    env(PAYLOAD_UPDATES_VAR).as_deref() == Some("1")
}

/// What the payload writes when a migrated host has no `<data>/launcher.json`: the launcher's
/// own store updater on, on the host's channel (RT-3075). Launcher self-update stays off: it
/// is the guarded, separately enabled path of ADR 0016.
pub fn default_launcher_json(channel: &str) -> String {
    let channel = if channel == "canary" {
        "canary"
    } else {
        "stable"
    };
    format!("{{\"channel\":\"{channel}\",\"payload_updates\":true}}\n")
}

/// Under a launcher without a `launcher.json`, writes one that turns the store update path on.
/// Returns whether it wrote the file. Never replaces an existing file (the owner's or an
/// earlier run's): the content goes to a temp file first, then a hard link claims the name,
/// which fails when the name is taken and leaves no half-written `launcher.json`. The launcher
/// reads it only at its start, see [`restart_launcher_service`].
pub fn enable_store_updates(
    dir: &Path,
    channel: &str,
    env: impl Fn(&str) -> Option<String>,
) -> std::io::Result<bool> {
    if env(LAUNCHER_VERSION_VAR).is_none() || launcher_updates_payload(&env) {
        return Ok(false);
    }
    let target = dir.join("launcher.json");
    if target.exists() {
        return Ok(false);
    }
    let tmp = dir.join(format!("launcher.json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, default_launcher_json(channel))?;
    let linked = std::fs::hard_link(&tmp, &target);
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Under a launcher with a `launcher.json` whose `channel` differs from the one this payload
/// updates on, rewrites only that field (other keys kept; temp file, then rename). The file is
/// written at boot, before the first heartbeat told the hub-assigned channel, so a canary host
/// can carry `stable` (RT-3075). Returns whether it rewrote. An unreadable or non-object file
/// is left alone. The launcher reads it only at its start.
pub fn sync_channel(
    dir: &Path,
    channel: &str,
    env: impl Fn(&str) -> Option<String>,
) -> std::io::Result<bool> {
    if env(LAUNCHER_VERSION_VAR).is_none() {
        return Ok(false);
    }
    let channel = if channel == "canary" {
        "canary"
    } else {
        "stable"
    };
    let target = dir.join("launcher.json");
    let Ok(bytes) = std::fs::read(&target) else {
        return Ok(false);
    };
    let Ok(mut doc) = dl_json::parse_slice(&bytes) else {
        return Ok(false);
    };
    let Some(obj) = doc.as_object_mut() else {
        return Ok(false);
    };
    if obj.get("channel").and_then(dl_json::Value::as_str) == Some(channel) {
        return Ok(false);
    }
    obj.insert("channel", channel);
    let tmp = dir.join(format!("launcher.json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{}\n", dl_json::to_string(&doc)))?;
    std::fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(true)
}

/// How long the stop of the launcher service may take.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Restarts the launcher's own service so that it re-reads `launcher.json`: the restart helper
/// (`<launcher exe> relaunch`, which the launcher 2.0.0 already dispatches) is started
/// detached, then the service is stopped through the service manager; the helper starts it
/// again. Fails without a launcher (no `DL_LAUNCHER_EXE`). The stop ends this process.
pub fn restart_launcher_service(
    dir: &Path,
    service: &str,
    env: impl Fn(&str) -> Option<String>,
    spawn_helper: impl FnOnce(&Path, &Path) -> Result<(), crate::Error>,
    control: &dyn dl_winsvc::control::ServiceControl,
) -> Result<(), String> {
    let exe = env(LAUNCHER_EXE_VAR)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "not running under a launcher".to_string())?;
    spawn_helper(&exe, dir).map_err(|e| format!("restart helper: {e}"))?;
    control
        .stop(service, STOP_WAIT)
        .map_err(|e| format!("stop {service}: {e}"))
}

/// Under the launcher, refreshes `<dir>/payload.alive`, its sign that the payload's main loop
/// still turns. A 1.x service writes nothing.
pub fn touch_alive(dir: &Path, env: impl Fn(&str) -> Option<String>) -> std::io::Result<()> {
    if env(LAUNCHER_VERSION_VAR).is_none() {
        return Ok(());
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    write_alive(dir, ms)
}

/// Writes the unix time in ms into the alive file. The content changes on every beat: an
/// empty file rewritten empty is not a change, and NTFS leaves its modification time alone
/// then, so the launcher read a live payload as silent and killed it every ~5 min (RT-3075).
pub fn write_alive(dir: &Path, unix_ms: u128) -> std::io::Result<()> {
    std::fs::write(dir.join("payload.alive"), unix_ms.to_string())
}

/// Heartbeat fields `launcher_version` and `payload_version` from the environment read by
/// `env`. A value that is not x.y.z is left out: the hub would refuse the whole heartbeat.
pub fn heartbeat_fields(env: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    [
        ("launcher_version", LAUNCHER_VERSION_VAR),
        ("payload_version", PAYLOAD_VERSION_VAR),
    ]
    .into_iter()
    .filter_map(|(field, var)| {
        let v: Version = env(var)?.parse().ok()?;
        Some((field, v.to_string()))
    })
    .collect()
}

/// Why this payload has no launcher, or `None` under one (RT-3075). A 1.x host that took a bare
/// 2.x payload (a release built without `--migration`) reports its 2.x version yet runs on the 1.x
/// service entry; it only reaches the launcher through the next migration release.
pub fn missing_launcher_reason(env: impl Fn(&str) -> Option<String>) -> Option<String> {
    if env(LAUNCHER_EXE_VAR).is_some() {
        return None;
    }
    Some(
        "not running under a launcher: this 2.x payload was installed by a 1.x updater from a \
         release without the embedded launcher; the next migration release \
         (dlops build-dl-agent --migration) moves the host to the launcher"
            .to_string(),
    )
}

// RT-3936: launcher.json rendered from the hub's `launcher` config section.
#[path = "launcher_json.rs"]
mod rendered;
pub use rendered::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_exe_is_told_from_a_payload() {
        let mut exe = vec![0u8; 100];
        exe.extend_from_slice(&launcher_mark());
        assert!(is_launcher_exe(&exe));
        assert!(!is_launcher_exe(b"MZ plain payload"));
        assert!(!is_launcher_exe(&[]));
    }

    #[test]
    fn the_payload_updater_is_held_only_when_the_launcher_says_it_updates() {
        assert!(!launcher_updates_payload(|_| None));
        assert!(!launcher_updates_payload(|_| Some("0".to_string())));
        assert!(launcher_updates_payload(
            |k| (k == PAYLOAD_UPDATES_VAR).then(|| "1".to_string())
        ));
    }

    #[test]
    fn the_registered_exe_is_the_launcher_when_it_started_this_process() {
        let payload = PathBuf::from("versions/2.0.0/payload.bin");
        assert_eq!(service_exe(payload.clone(), |_| None), payload);
        assert_eq!(
            service_exe(payload.clone(), |_| Some(String::new())),
            payload
        );
        let env = |k: &str| (k == LAUNCHER_EXE_VAR).then(|| "dl-agent.exe".to_string());
        assert_eq!(service_exe(payload, env), PathBuf::from("dl-agent.exe"));
    }

    #[test]
    fn a_payload_without_a_launcher_says_how_it_migrates() {
        let none = |_: &str| None;
        let why = missing_launcher_reason(none).unwrap();
        assert!(why.starts_with("not running under a launcher"));
        assert!(why.contains("--migration"));
        let under = |k: &str| (k == LAUNCHER_EXE_VAR).then(|| "dl-agent.exe".to_string());
        assert_eq!(missing_launcher_reason(under), None);
    }

    #[test]
    fn the_alive_file_is_written_only_under_the_launcher() {
        let dir = std::env::temp_dir().join(format!("dl-alive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("payload.alive"));
        touch_alive(&dir, |_| None).unwrap();
        assert!(!dir.join("payload.alive").exists());
        touch_alive(&dir, |_| Some("2.0.0".to_string())).unwrap();
        assert!(dir.join("payload.alive").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_beat_changes_the_alive_file_content() {
        let dir = std::env::temp_dir().join(format!("dl-alive-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_alive(&dir, 1_000).unwrap();
        let first = std::fs::read(dir.join("payload.alive")).unwrap();
        write_alive(&dir, 61_000).unwrap();
        let second = std::fs::read(dir.join("payload.alive")).unwrap();
        assert!(!first.is_empty(), "an empty rewrite leaves the mtime alone");
        assert_ne!(first, second);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versions_are_reported_only_when_the_launcher_set_well_formed_ones() {
        assert!(heartbeat_fields(|_| None).is_empty());
        let env = |k: &str| match k {
            LAUNCHER_VERSION_VAR => Some("2.0.0".to_string()),
            PAYLOAD_VERSION_VAR => Some("2.0.1".to_string()),
            _ => None,
        };
        assert_eq!(
            heartbeat_fields(env),
            [
                ("launcher_version", "2.0.0".to_string()),
                ("payload_version", "2.0.1".to_string())
            ]
        );
        assert!(heartbeat_fields(|_| Some("dev".to_string())).is_empty());
    }
    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dl-switch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn under_launcher(k: &str) -> Option<String> {
        match k {
            LAUNCHER_VERSION_VAR => Some("2.0.0".into()),
            LAUNCHER_EXE_VAR => Some("dl-agent.exe".into()),
            _ => None,
        }
    }

    #[test]
    fn launcher_json_is_written_when_absent_under_a_launcher() {
        let d = tmp("write");
        assert!(enable_store_updates(&d, "canary", under_launcher).unwrap());
        let text = std::fs::read_to_string(d.join("launcher.json")).unwrap();
        assert_eq!(text, "{\"channel\":\"canary\",\"payload_updates\":true}\n");
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().collect();
        assert_eq!(names.len(), 1, "no temp file is left behind");
        assert!(!enable_store_updates(&d, "canary", under_launcher).unwrap());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sync_channel_rewrites_only_the_channel_field() {
        let d = tmp("sync");
        let f = d.join("launcher.json");
        std::fs::write(
            &f,
            "{\"channel\":\"stable\",\"payload_updates\":true,\"x\":1}",
        )
        .unwrap();
        assert!(sync_channel(&d, "canary", under_launcher).unwrap());
        let v = dl_json::parse_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(
            v.get("channel").and_then(dl_json::Value::as_str),
            Some("canary")
        );
        assert_eq!(
            v.get("payload_updates").and_then(dl_json::Value::as_bool),
            Some(true)
        );
        assert!(v.get("x").is_some());
        assert!(
            !sync_channel(&d, "canary", under_launcher).unwrap(),
            "same channel: no write"
        );
        assert!(
            !sync_channel(&d, "canary", |_| None).unwrap(),
            "no launcher: no write"
        );
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            1,
            "no temp file is left behind"
        );
        std::fs::write(&f, "not json").unwrap();
        assert!(!sync_channel(&d, "stable", under_launcher).unwrap());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "not json");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_existing_launcher_json_is_never_overwritten() {
        let d = tmp("keep");
        std::fs::write(d.join("launcher.json"), "{\"payload_updates\":false}").unwrap();
        assert!(!enable_store_updates(&d, "stable", under_launcher).unwrap());
        assert_eq!(
            std::fs::read_to_string(d.join("launcher.json")).unwrap(),
            "{\"payload_updates\":false}"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nothing_is_written_without_a_launcher_or_when_it_already_updates() {
        let d = tmp("none");
        assert!(!enable_store_updates(&d, "stable", |_| None).unwrap());
        let on = |k: &str| match k {
            PAYLOAD_UPDATES_VAR => Some("1".to_string()),
            other => under_launcher(other),
        };
        assert!(!enable_store_updates(&d, "stable", on).unwrap());
        assert!(!d.join("launcher.json").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_written_file_is_what_the_launcher_reads() {
        let c = default_launcher_json("canary");
        let v = dl_json::parse(&c).unwrap();
        assert_eq!(
            v.get("payload_updates").and_then(|x| x.as_bool()),
            Some(true)
        );
        assert_eq!(v.get("channel").and_then(|x| x.as_str()), Some("canary"));
        assert!(default_launcher_json("weird").contains("\"stable\""));
    }

    #[test]
    fn the_service_restart_starts_the_helper_then_stops_the_service() {
        use dl_winsvc::control::{Call, FakeControl};
        use dl_winsvc::scm::{StartType, State};
        let ctl = FakeControl::new().with_service("dl-agent", State::Running, StartType::Automatic);
        let mut seen = None;
        restart_launcher_service(
            Path::new("data"),
            "dl-agent",
            under_launcher,
            |exe, dir| {
                seen = Some((exe.to_path_buf(), dir.to_path_buf()));
                Ok(())
            },
            &ctl,
        )
        .unwrap();
        assert_eq!(
            seen,
            Some((PathBuf::from("dl-agent.exe"), PathBuf::from("data")))
        );
        assert_eq!(ctl.calls(), vec![Call::Stop("dl-agent".into())]);
    }

    #[test]
    fn the_service_restart_needs_a_launcher_and_a_helper() {
        use dl_winsvc::control::FakeControl;
        let ctl = FakeControl::new();
        let e = restart_launcher_service(Path::new("d"), "s", |_| None, |_, _| Ok(()), &ctl);
        assert!(e.unwrap_err().contains("launcher"));
        let e = restart_launcher_service(
            Path::new("d"),
            "s",
            under_launcher,
            |_, _| Err(crate::Error::Config("x".into())),
            &ctl,
        );
        assert!(e.is_err());
        assert!(ctl.calls().is_empty(), "no stop without a running helper");
    }
}
