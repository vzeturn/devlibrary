//! RT-3936 S1: `<data>/launcher.json` rendered from the hub-held `launcher` config section
//! (docs/plans/rt-3936-hub-config-authority.md §3). The 2.x launcher reads the file only when it
//! starts, so a change of what it acts on needs one launcher service restart; the restart guard
//! here keeps that to one per rendered file and at most [`RESTART_CAP_PER_HOUR`] an hour.

use std::io::ErrorKind;
use std::path::Path;

use dl_hash::{Digest, Sha256};
use dl_json::{Value, json};

/// The file the launcher reads at its start.
pub const LAUNCHER_JSON: &str = "launcher.json";
/// The file as it was before the last write by [`reconcile`].
pub const LAUNCHER_JSON_PREV: &str = "launcher.json.prev";
/// The restart guard's record.
pub const RESTART_LOG: &str = "launcher_restarts.json";
/// Launcher restarts for config changes allowed in one hour.
pub const RESTART_CAP_PER_HOUR: usize = 3;
const HOUR: u64 = 3600;

/// What the launcher acts on: mirrors `dl_agent_launcher::config::LauncherConfig` (a contract
/// test in that crate pins the two together).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Release channel, `stable` or `canary`.
    pub channel: String,
    /// The launcher installs payload releases.
    pub payload_updates: bool,
    /// The launcher replaces its own exe.
    pub launcher_updates: bool,
    /// The launcher polls for content packs.
    pub content_updates: bool,
}

impl Default for Settings {
    /// No file: everything off on stable, as the launcher reads it.
    fn default() -> Settings {
        Settings {
            channel: "stable".into(),
            payload_updates: false,
            launcher_updates: false,
            content_updates: false,
        }
    }
}

impl Settings {
    /// Reads file bytes the way the launcher does; an error means the launcher runs all off.
    pub fn parse(bytes: &[u8]) -> Result<Settings, String> {
        let v = dl_json::parse_slice(bytes).map_err(|e| format!("parse: {e}"))?;
        let flag = |k: &str| match v.get(k) {
            None => Ok(false),
            Some(x) => x
                .as_bool()
                .ok_or_else(|| format!("parse: {k} must be true or false")),
        };
        let channel = match v.get("channel").map(Value::as_str) {
            None => "stable",
            Some(Some(c @ ("stable" | "canary"))) => c,
            Some(_) => return Err("parse: channel must be stable or canary".into()),
        };
        Ok(Settings {
            channel: channel.into(),
            payload_updates: flag("payload_updates")?,
            launcher_updates: flag("launcher_updates")?,
            content_updates: flag("content_updates")?,
        })
    }
}

/// The `launcher.json` the hub wants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desired {
    /// What the launcher should act on.
    pub settings: Settings,
    /// The hub config version the file was rendered from, read back as `applied_version`.
    pub hub_config_version: u64,
}

impl Desired {
    /// From a hub config body: `None` when it has no `launcher` object (an older hub), which
    /// leaves the file alone. `launcher_updates` and `content_updates` are on only when the
    /// section says `true`; `payload_updates` is the fleet default (on) unless it says `false`.
    /// The channel is the hub-assigned one, not part of the section.
    pub fn from_body(body: &Value, channel: &str, version: u64) -> Option<Desired> {
        let section = body.get("launcher").filter(|s| s.is_object())?;
        let flag = |k: &str| section.get(k).and_then(Value::as_bool);
        Some(Desired {
            settings: Settings {
                channel: if channel == "canary" {
                    "canary"
                } else {
                    "stable"
                }
                .into(),
                payload_updates: flag("payload_updates") != Some(false),
                launcher_updates: flag("launcher_updates") == Some(true),
                content_updates: flag("content_updates") == Some(true),
            },
            hub_config_version: version,
        })
    }

    /// The file text, keys in a fixed order so that the same wish gives the same bytes.
    pub fn render(&self) -> String {
        let s = &self.settings;
        format!(
            "{{\"channel\":\"{}\",\"payload_updates\":{},\"launcher_updates\":{},\"content_updates\":{},\"hub_config_version\":{}}}\n",
            s.channel,
            s.payload_updates,
            s.launcher_updates,
            s.content_updates,
            self.hub_config_version
        )
    }
}

/// First 16 hex digits of the SHA-256 of the file bytes.
pub fn digest(bytes: &[u8]) -> String {
    let mut h = dl_encoding::hex::encode(Sha256::digest(bytes));
    h.truncate(16);
    h
}

/// The file as found on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileState {
    /// The file exists.
    pub present: bool,
    /// [`digest`] of the file bytes.
    pub digest: Option<String>,
    /// `hub_config_version` read back from the file.
    pub applied_version: Option<u64>,
    /// What the launcher acts on (all off when the file is missing or bad).
    pub settings: Settings,
    /// Why the file could not be read or understood (`read: ..`, `parse: ..`).
    pub error: Option<String>,
}

impl FileState {
    /// The heartbeat's `launcher_cfg` object.
    pub fn to_json(&self, state: &str) -> Value {
        json!({
            "present": self.present, "digest": self.digest.clone(), "applied_version": self.applied_version,
            "channel": self.settings.channel.clone(), "payload_updates": self.settings.payload_updates,
            "launcher_updates": self.settings.launcher_updates, "content_updates": self.settings.content_updates,
            "error": self.error.clone(), "state": state,
        })
    }
}

/// `launcher_cfg` of a host without a launcher (1.x service, bare payload, Linux demo).
pub fn no_launcher_json() -> Value {
    json!({
        "present": false, "digest": null, "applied_version": null, "channel": null,
        "payload_updates": null, "launcher_updates": null, "content_updates": null,
        "error": "no_launcher", "state": "no_launcher",
    })
}

/// Reads `<dir>/launcher.json`.
pub fn read_state(dir: &Path) -> FileState {
    let bytes = match std::fs::read(dir.join(LAUNCHER_JSON)) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return FileState {
                present: false,
                digest: None,
                applied_version: None,
                settings: Settings::default(),
                error: None,
            };
        }
        Err(e) => {
            return FileState {
                present: true,
                digest: None,
                applied_version: None,
                settings: Settings::default(),
                error: Some(format!("read: {e}")),
            };
        }
    };
    let applied_version = dl_json::parse_slice(&bytes)
        .ok()
        .and_then(|v| v.get("hub_config_version").and_then(Value::as_u64));
    let (settings, error) = match Settings::parse(&bytes) {
        Ok(s) => (s, None),
        Err(e) => (Settings::default(), Some(e)),
    };
    FileState {
        present: true,
        digest: Some(digest(&bytes)),
        applied_version,
        settings,
        error,
    }
}

/// What [`reconcile`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconciled {
    /// [`digest`] of the file before, `None` when there was none.
    pub before_digest: Option<String>,
    /// [`digest`] of the wanted file.
    pub after_digest: String,
    /// The file was replaced (or created).
    pub written: bool,
    /// What the launcher acts on changed, so it needs a restart to read it.
    pub needs_restart: bool,
}

/// Makes `<dir>/launcher.json` hold `want`. Identical bytes: nothing written. Otherwise the old
/// file is copied to `launcher.json.prev`, the new one goes to a temp file and is renamed over
/// the name, and it is read back; a read-back that does not give `want` restores the old file.
/// A change of `hub_config_version` alone is written but needs no restart.
pub fn reconcile(dir: &Path, want: &Desired) -> Result<Reconciled, String> {
    let path = dir.join(LAUNCHER_JSON);
    let text = want.render();
    let after_digest = digest(text.as_bytes());
    let before = match std::fs::read(&path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let before_digest = before.as_deref().map(digest);
    if before.as_deref() == Some(text.as_bytes()) {
        return Ok(Reconciled {
            before_digest,
            after_digest,
            written: false,
            needs_restart: false,
        });
    }
    let old = before
        .as_deref()
        .and_then(|b| Settings::parse(b).ok())
        .unwrap_or_default();
    if let Some(b) = &before {
        write_atomic(dir, LAUNCHER_JSON_PREV, b)?;
    }
    write_atomic(dir, LAUNCHER_JSON, text.as_bytes())?;
    let back = std::fs::read(&path)
        .map_err(|e| format!("read back: {e}"))
        .and_then(|b| Settings::parse(&b));
    if back.as_ref() != Ok(&want.settings) {
        let restored = match &before {
            Some(b) => write_atomic(dir, LAUNCHER_JSON, b),
            None => std::fs::remove_file(&path).map_err(|e| e.to_string()),
        };
        let why = back.err().unwrap_or_else(|| "read back differs".into());
        return Err(match restored {
            Ok(()) => format!("{why}; previous launcher.json restored"),
            Err(e) => format!("{why}; restore failed: {e}"),
        });
    }
    Ok(Reconciled {
        needs_restart: old != want.settings,
        before_digest,
        after_digest,
        written: true,
    })
}

/// Writes `<dir>/<name>` through a temp file and a rename.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    let target = dir.join(name);
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, &target))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("write {}: {e}", target.display())
        })
}

/// What the restart guard decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// Nothing waits for a restart.
    Idle,
    /// Restart the launcher now; the guard has counted it.
    Go,
    /// A restart waits, but the hourly cap is used up; asked again at the next beat.
    Capped,
}

/// The restart guard. `needed` is the digest of a file just written that changed what the
/// launcher acts on; it waits (persisted, so an agent restart keeps it) until the cap allows.
/// A digest already restarted for is not restarted for again, so an identical config never
/// loops; `now` is seconds since the epoch.
pub fn plan_restart(dir: &Path, needed: Option<&str>, now: u64) -> Result<Restart, String> {
    let path = dir.join(RESTART_LOG);
    let log = match std::fs::read(&path) {
        Ok(b) => dl_json::parse_slice(&b).unwrap_or(Value::Null),
        Err(e) if e.kind() == ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let text = |k: &str| log.get(k).and_then(Value::as_str).map(str::to_string);
    let last = text("for");
    let mut pending = text("pending");
    let mut recent: Vec<u64> = log
        .get("restarts")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    recent.retain(|t| now.saturating_sub(*t) < HOUR && *t <= now);
    if let Some(d) = needed.filter(|d| last.as_deref() != Some(*d)) {
        pending = Some(d.to_string());
    }
    let Some(p) = pending.clone() else {
        return Ok(Restart::Idle);
    };
    let (decision, last) = if recent.len() >= RESTART_CAP_PER_HOUR {
        (Restart::Capped, last)
    } else {
        recent.push(now);
        pending = None;
        (Restart::Go, Some(p))
    };
    let record = json!({"restarts": recent, "for": last, "pending": pending});
    write_atomic(
        dir,
        RESTART_LOG,
        format!("{}\n", dl_json::to_string(&record)).as_bytes(),
    )?;
    Ok(decision)
}

/// The restart [`plan_restart`] allowed did not happen: the digest it consumed waits again (the
/// attempt stays in the hourly count, so a service that never restarts is still capped).
pub fn restart_failed(dir: &Path) -> Result<(), String> {
    let path = dir.join(RESTART_LOG);
    let b = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let log = dl_json::parse_slice(&b).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let Some(done) = log.get("for").and_then(Value::as_str).map(str::to_string) else {
        return Ok(());
    };
    let record = json!({"restarts": log.get("restarts").cloned().unwrap_or(Value::Null),
        "for": Value::Null, "pending": done});
    write_atomic(
        dir,
        RESTART_LOG,
        format!("{}\n", dl_json::to_string(&record)).as_bytes(),
    )
}

/// Whether a restart waits on the hourly cap.
pub fn restart_pending(dir: &Path) -> bool {
    std::fs::read(dir.join(RESTART_LOG))
        .ok()
        .and_then(|b| dl_json::parse_slice(&b).ok())
        .is_some_and(|v| v.get("pending").and_then(Value::as_str).is_some())
}

#[cfg(test)]
#[path = "launcher_json_tests.rs"]
mod tests;
