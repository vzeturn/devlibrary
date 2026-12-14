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

/// Set to `1` when the launcher itself installs payload releases.
pub const PAYLOAD_UPDATES_VAR: &str = "DL_LAUNCHER_PAYLOAD_UPDATES";

/// Whether the launcher owns payload updates. The payload is the 1.x agent, whose own
/// updater reads the same release line: left on, it would replace `payload.bin` inside the
/// launcher's version store (RT-3075).
pub fn launcher_updates_payload(env: impl Fn(&str) -> Option<String>) -> bool {
    env(PAYLOAD_UPDATES_VAR).as_deref() == Some("1")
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
