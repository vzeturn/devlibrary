//! Boot-recovery marker. Before the launcher starts a payload version it records
//! `{version, attempts, confirmed}` in `boot.json`; the first healthy probe confirms it. If the
//! machine loses power, or the launcher itself dies, before confirmation more than
//! [`MAX_BOOT_ATTEMPTS` times, the next start rolls back to the previous payload instead of
//! booting the same suspect version again.

use std::fs;
use std::path::{Path, PathBuf};

use dl_json::{Value, json};

use crate::Error;
use crate::store::Store;

/// Unconfirmed launcher starts of one version after which it is rolled back.
pub const MAX_BOOT_ATTEMPTS: u64 = 3;

/// What the marker holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    /// Payload version being started.
    pub version: String,
    /// Launcher starts that began this version.
    pub attempts: u64,
    /// A health probe has passed.
    pub confirmed: bool,
}

/// What `recover` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing pending; start `current`.
    Clean,
    /// A suspect version was rolled back.
    RolledBack {
        /// The version that never got confirmed.
        from: String,
        /// The version that is current now.
        to: String,
    },
    /// Unconfirmed but no previous version exists: keep trying the current one.
    NoPrevious,
}

/// `boot.json` in the data directory.
pub struct BootMarker {
    path: PathBuf,
}

fn io(what: &str, e: std::io::Error) -> Error {
    Error::Store(format!("{what}: {e}"))
}

impl BootMarker {
    /// Marker file `<data>/boot.json`.
    pub fn new(data_dir: &Path) -> BootMarker {
        BootMarker {
            path: data_dir.join("boot.json"),
        }
    }

    /// Reads the marker; a missing or unreadable file is "no marker".
    pub fn read(&self) -> Option<Marker> {
        let v = dl_json::parse(&fs::read_to_string(&self.path).ok()?).ok()?;
        Some(Marker {
            version: v.get("version")?.as_str()?.to_string(),
            attempts: v.get("attempts")?.as_u64()?,
            confirmed: v.get("confirmed")?.as_bool()?,
        })
    }

    fn write(&self, m: &Marker) -> Result<(), Error> {
        let v: Value = json!({
            "version": m.version,
            "attempts": m.attempts,
            "confirmed": m.confirmed,
        });
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, dl_json::to_string(&v)).map_err(|e| io("write boot marker", e))?;
        fs::rename(&tmp, &self.path).map_err(|e| io("swap boot marker", e))
    }

    /// A launcher start is about to run `version`: counts the attempt unless it is already
    /// confirmed (then a new unconfirmed record starts at 1).
    pub fn begin(&self, version: &str) -> Result<(), Error> {
        let attempts = match self.read() {
            Some(m) if m.version == version && !m.confirmed => m.attempts + 1,
            _ => 1,
        };
        self.write(&Marker {
            version: version.to_string(),
            attempts,
            confirmed: false,
        })
    }

    /// The running version passed a health probe.
    pub fn confirm(&self) -> Result<(), Error> {
        match self.read() {
            Some(mut m) => {
                m.confirmed = true;
                self.write(&m)
            }
            None => Ok(()),
        }
    }

    /// Removes the marker.
    pub fn clear(&self) -> Result<(), Error> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io("clear boot marker", e)),
            _ => Ok(()),
        }
    }

    /// Run first on every launcher start: rolls back a version that was started
    /// [`MAX_BOOT_ATTEMPTS`] times without ever being confirmed.
    pub fn recover<S: Store>(&self, store: &mut S) -> Result<Recovery, Error> {
        let Some(m) = self.read() else {
            return Ok(Recovery::Clean);
        };
        if m.confirmed
            || m.attempts < MAX_BOOT_ATTEMPTS
            || store.current().as_deref() != Some(&m.version)
        {
            return Ok(Recovery::Clean);
        }
        if store.previous().is_none() {
            return Ok(Recovery::NoPrevious);
        }
        store.rollback()?;
        store.reject(&m.version)?;
        let to = store.current().unwrap_or_default();
        let keep: Vec<String> = store.current().into_iter().collect();
        store.prune(&keep)?;
        self.clear()?;
        Ok(Recovery::RolledBack {
            from: m.version,
            to,
        })
    }
}
