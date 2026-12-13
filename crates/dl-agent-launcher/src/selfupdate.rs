//! Launcher self-update (ADR 0016 decision 4).
//!
//! The launcher is the service binary, so replacing it is the one step that can strand a
//! machine. The mechanism is the 1.x one: stage `launcher.new`, rename-swap, keep
//! `launcher.prev`, restore it when the new exe is never confirmed. It runs only when the
//! operator enables it ([`check_and_swap`], off by default until the live Windows test).

use crate::Error;
use crate::manifest::{Kind, PackageManifest, TrustedKeys, Verified, parse_version};
use crate::update::Hub;

/// What a launcher update would be allowed to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Allowed in principle; carries the target version.
    Eligible(String),
    /// Not now, with the reason.
    Skip(String),
}

/// The guards: launcher kind, strictly newer, only a `required` release, and never in the
/// same step as a payload update (so a failure has one cause).
pub fn plan(
    running: &str,
    m: &PackageManifest,
    required: bool,
    payload_update_in_flight: bool,
) -> Result<Plan, Error> {
    if m.kind != Kind::Launcher {
        return Err(Error::Manifest(format!(
            "not a launcher manifest: {}",
            m.kind.as_str()
        )));
    }
    if parse_version(&m.version)? <= parse_version(running)? {
        return Ok(Plan::Skip(format!(
            "{} is not newer than {running}",
            m.version
        )));
    }
    if !required {
        return Ok(Plan::Skip(
            "launcher updates only on required releases".into(),
        ));
    }
    if payload_update_in_flight {
        return Ok(Plan::Skip("a payload update is in flight".into()));
    }
    Ok(Plan::Eligible(m.version.clone()))
}

/// Unconfirmed starts of a swapped-in launcher after which the previous exe is restored.
pub const MAX_SWAP_ATTEMPTS: u64 = 3;

/// What [`Swap::recover`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum SwapRecovery {
    /// No swap pending (or already confirmed).
    Clean,
    /// A swap is pending and still within its attempts.
    Pending(u64),
    /// The new exe never got confirmed; `launcher.prev` was restored. Exit so the SCM restarts.
    RestoredPrevious,
}

/// Rename-swap of the launcher exe (the 1.x technique): stage `launcher.new` next to the exe,
/// move the exe to `launcher.prev`, move the new one in, count unconfirmed starts in
/// `launcher.swap`, and restore `launcher.prev` if the new exe is never confirmed.
pub struct Swap {
    exe: std::path::PathBuf,
}

impl Swap {
    /// For the launcher exe at `exe`; the side files live in the same directory.
    pub fn new(exe: &std::path::Path) -> Swap {
        Swap {
            exe: exe.to_path_buf(),
        }
    }

    fn side(&self, ext: &str) -> std::path::PathBuf {
        let mut n = self.exe.as_os_str().to_owned();
        n.push(".");
        n.push(ext);
        n.into()
    }

    fn io(what: &str, e: std::io::Error) -> Error {
        Error::Store(format!("{what}: {e}"))
    }

    fn attempts(&self) -> Option<u64> {
        std::fs::read_to_string(self.side("swap"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// Writes the verified bytes to `launcher.new` (never touches the running exe).
    pub fn stage(&self, m: &PackageManifest, bytes: &[u8]) -> Result<(), Error> {
        if m.kind != Kind::Launcher {
            return Err(Error::Manifest(format!(
                "not a launcher manifest: {}",
                m.kind.as_str()
            )));
        }
        m.check_bytes(bytes)?;
        std::fs::write(self.side("version"), &m.version)
            .map_err(|e| Self::io("staged version", e))?;
        let (new, tmp) = (self.side("new"), self.side("new.tmp"));
        std::fs::write(&tmp, bytes).map_err(|e| Self::io("stage launcher", e))?;
        std::fs::rename(&tmp, &new).map_err(|e| Self::io("stage launcher", e))
    }

    /// Swaps the staged exe in. A failed second rename puts the old exe back. The caller then
    /// exits so the service manager starts the new exe.
    pub fn swap(&self) -> Result<(), Error> {
        let (new, prev) = (self.side("new"), self.side("prev"));
        if !new.is_file() {
            return Err(Error::Store("no staged launcher".into()));
        }
        let _ = std::fs::remove_file(&prev);
        std::fs::rename(&self.exe, &prev).map_err(|e| Self::io("keep launcher.prev", e))?;
        if let Err(e) = std::fs::rename(&new, &self.exe) {
            let _ = std::fs::rename(&prev, &self.exe);
            return Err(Self::io("swap launcher", e));
        }
        std::fs::write(self.side("swap"), "0").map_err(|e| Self::io("swap marker", e))
    }

    /// Run first on every start of the (possibly new) launcher: counts the start, and after
    /// [`MAX_SWAP_ATTEMPTS`] unconfirmed starts restores `launcher.prev`.
    pub fn recover(&self) -> Result<SwapRecovery, Error> {
        let Some(n) = self.attempts() else {
            return Ok(SwapRecovery::Clean);
        };
        if n >= MAX_SWAP_ATTEMPTS {
            let prev = self.side("prev");
            if prev.is_file() {
                let bad = self.side("bad");
                let _ = std::fs::remove_file(&bad);
                std::fs::rename(&self.exe, &bad)
                    .map_err(|e| Self::io("set aside bad launcher", e))?;
                if let Err(e) = std::fs::rename(&prev, &self.exe) {
                    let _ = std::fs::rename(&bad, &self.exe);
                    return Err(Self::io("restore launcher.prev", e));
                }
                let _ = std::fs::remove_file(self.side("swap"));
                // Without this the next poll would install the same bad exe again.
                if let Ok(v) = std::fs::read_to_string(self.side("version")) {
                    std::fs::write(self.side("rejected"), v)
                        .map_err(|e| Self::io("remember bad launcher", e))?;
                }
                return Ok(SwapRecovery::RestoredPrevious);
            }
            let _ = std::fs::remove_file(self.side("swap"));
            return Ok(SwapRecovery::Clean);
        }
        std::fs::write(self.side("swap"), (n + 1).to_string())
            .map_err(|e| Self::io("swap marker", e))?;
        Ok(SwapRecovery::Pending(n + 1))
    }

    /// Whether `version` was swapped in once and had to be restored from `launcher.prev`.
    pub fn is_rejected(&self, version: &str) -> bool {
        std::fs::read_to_string(self.side("rejected")).is_ok_and(|v| v.trim() == version)
    }

    /// Whether `version` was already swapped in and confirmed. Guards against a release whose
    /// exe reports an older version, which would otherwise be swapped in on every poll.
    pub fn is_installed(&self, version: &str) -> bool {
        std::fs::read_to_string(self.side("installed")).is_ok_and(|v| v.trim() == version)
    }

    /// The new launcher ran healthy (payload confirmed): drop the marker.
    pub fn confirm(&self) {
        if self.attempts().is_some() {
            // Failure only weakens the repeat-swap guard; the confirm itself must still happen.
            if let Err(e) = std::fs::rename(self.side("version"), self.side("installed")) {
                eprintln!("dl-agent-launcher: cannot record the installed launcher: {e}");
            }
        }
        let _ = std::fs::remove_file(self.side("swap"));
    }
}

/// What [`check_and_swap`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum SelfUpdate {
    /// Feature flag off, or nothing to do; carries the reason.
    Skipped(String),
    /// The new launcher is swapped in; the caller must exit so the service manager restarts it.
    Swapped(String),
}

/// One launcher self-update check: manifest -> verify -> [`plan`] -> download -> stage -> swap.
/// Behind `enabled` (default off in the binary): when false nothing is fetched or touched, so
/// 1.4.x and stable users see no change. Any error before the swap leaves the exe untouched.
#[allow(clippy::too_many_arguments)]
pub fn check_and_swap<H: Hub>(
    enabled: bool,
    hub: &H,
    swap: &Swap,
    trusted: &TrustedKeys,
    running: &str,
    channel: &str,
    required: bool,
    payload_update_in_flight: bool,
) -> Result<SelfUpdate, Error> {
    if !enabled {
        return Ok(SelfUpdate::Skipped(
            "launcher self-update is disabled".into(),
        ));
    }
    let Some(text) = hub.manifest(Kind::Launcher, channel)? else {
        return Ok(SelfUpdate::Skipped("no launcher manifest".into()));
    };
    let Verified {
        manifest: m,
        required: signed_required,
    } = PackageManifest::open(&text, &hub.target(), trusted)?;
    if m.channel != channel {
        return Err(Error::Manifest("manifest is for another channel".into()));
    }
    match plan(
        running,
        &m,
        required && signed_required,
        payload_update_in_flight,
    )? {
        Plan::Skip(why) => Ok(SelfUpdate::Skipped(why)),
        Plan::Eligible(v) if swap.is_rejected(&v) || swap.is_installed(&v) => Ok(
            SelfUpdate::Skipped(format!("{v} was already installed or rolled back")),
        ),
        Plan::Eligible(v) => {
            let bytes = hub.download(&m.url)?;
            swap.stage(&m, &bytes)?;
            swap.swap()?;
            Ok(SelfUpdate::Swapped(v))
        }
    }
}
