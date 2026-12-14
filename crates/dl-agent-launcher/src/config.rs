//! `<data>/launcher.json`: which updates this box takes. No file means everything off.

use std::fs;
use std::path::Path;

use dl_json::Value;

use crate::Error;

/// The update settings of one box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherConfig {
    /// Release channel, `stable` or `canary`.
    pub channel: String,
    /// Poll the hub for payload updates.
    pub payload_updates: bool,
    /// Replace the launcher exe from the hub (needs the live Windows rollback test first).
    pub launcher_updates: bool,
    /// Poll the hub for content packs (SQL, guides, templates); the payload keeps running.
    pub content_updates: bool,
}

impl Default for LauncherConfig {
    fn default() -> LauncherConfig {
        LauncherConfig {
            channel: "stable".into(),
            payload_updates: false,
            launcher_updates: false,
            content_updates: false,
        }
    }
}

impl LauncherConfig {
    /// Reads `<data>/launcher.json`. A file that cannot be read or understood is an error, so
    /// a typo never turns an update path on.
    pub fn load(data_dir: &Path) -> Result<LauncherConfig, Error> {
        let bad = |m: String| Error::Store(format!("launcher.json: {m}"));
        let text = match fs::read_to_string(data_dir.join("launcher.json")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LauncherConfig::default());
            }
            Err(e) => return Err(bad(e.to_string())),
        };
        let v = dl_json::parse(&text).map_err(|e| bad(e.to_string()))?;
        let flag = |k: &str| match v.get(k) {
            None => Ok(false),
            Some(x) => x
                .as_bool()
                .ok_or_else(|| bad(format!("{k} must be true or false"))),
        };
        let channel = match v.get("channel").map(Value::as_str) {
            None => "stable",
            Some(Some(c @ ("stable" | "canary"))) => c,
            Some(_) => return Err(bad("channel must be stable or canary".into())),
        };
        Ok(LauncherConfig {
            channel: channel.to_string(),
            payload_updates: flag("payload_updates")?,
            launcher_updates: flag("launcher_updates")?,
            content_updates: flag("content_updates")?,
        })
    }
}
