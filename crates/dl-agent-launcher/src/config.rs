//! Launcher settings from <data>/launcher.json. Every update flag defaults to off, so a
//! missing file (every 1.x machine) changes nothing.

use std::path::Path;

use crate::Error;
use crate::manifest::Kind;

/// Hub product line all kinds are fetched under (ADR 0016: kinds are selected with ?kind=).
pub const HUB_PRODUCT: &str = "dl-agent";

/// The kind query value for a hub fetch; the payload line has none (1.x behaviour).
pub fn kind_query(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Payload => None,
        Kind::Content => Some("content"),
        Kind::Launcher => Some("launcher"),
    }
}

/// Launcher settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherConfig {
    /// Poll the hub for payload updates (default off).
    pub payload_updates: bool,
    /// Poll the hub for launcher self-updates (default off).
    pub launcher_updates: bool,
    /// Only required launcher releases replace the exe (default true).
    pub launcher_required: bool,
    /// Release channel.
    pub channel: String,
    /// Poll period in seconds (at least 30).
    pub interval_s: u64,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        LauncherConfig {
            payload_updates: false,
            launcher_updates: false,
            launcher_required: true,
            channel: "stable".into(),
            interval_s: 900,
        }
    }
}

impl LauncherConfig {
    /// Any hub polling wanted?
    pub fn polling(&self) -> bool {
        self.payload_updates || self.launcher_updates
    }

    /// Parses the JSON text; absent keys keep their defaults, wrong types are errors.
    pub fn parse(text: &str) -> Result<LauncherConfig, Error> {
        let v = dl_json::parse(text).map_err(|e| Error::Store(format!("launcher.json: {e}")))?;
        let mut c = LauncherConfig::default();
        let bad = |k: &str| Error::Store(format!("launcher.json: {k} has the wrong type"));
        let flag = |k: &str, into: &mut bool| -> Result<(), Error> {
            if let Some(x) = v.get(k) {
                *into = x.as_bool().ok_or_else(|| bad(k))?;
            }
            Ok(())
        };
        flag("payload_updates", &mut c.payload_updates)?;
        flag("launcher_updates", &mut c.launcher_updates)?;
        flag("launcher_required", &mut c.launcher_required)?;
        if let Some(x) = v.get("channel") {
            c.channel = x.as_str().ok_or_else(|| bad("channel"))?.to_string();
        }
        if let Some(x) = v.get("interval_s") {
            c.interval_s = x
                .as_u64()
                .filter(|n| *n >= 30)
                .ok_or_else(|| bad("interval_s"))?;
        }
        Ok(c)
    }

    /// Reads <data>/launcher.json; a missing file is the all-off default, an unreadable or
    /// malformed one is an error (the caller keeps updates off and logs it).
    pub fn load(data_dir: &Path) -> Result<LauncherConfig, Error> {
        match std::fs::read_to_string(data_dir.join("launcher.json")) {
            Ok(t) => LauncherConfig::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LauncherConfig::default()),
            Err(e) => Err(Error::Store(format!("launcher.json: {e}"))),
        }
    }
}
