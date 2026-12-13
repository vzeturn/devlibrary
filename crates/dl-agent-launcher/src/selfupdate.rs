//! Launcher self-update (ADR 0016 decision 4).
//!
//! The launcher is the service binary, so replacing it is the one step that can strand a
//! machine. The mechanism is the 1.x one: stage `launcher.new`, rename-swap, keep
//! `launcher.prev`, restore it when the new exe is never confirmed. It runs only when the
//! operator enables it ([`check_and_swap`], off by default until the live Windows test).

use std::io::{ErrorKind, Write};

use crate::manifest::{Kind, PackageManifest, TrustedKeys, Verified, parse_version};
use crate::update::Hub;
use crate::{Error, PRODUCT};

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

/// Swap of the launcher exe: stage `launcher.new` next to the exe, keep the current one as
/// `launcher.prev`, rename the new one over it, count unconfirmed starts in `launcher.swap`, and
/// restore `launcher.prev` if the new exe is never confirmed. The exe path is never empty.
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

    /// `None`: no swap pending. A damaged marker still counts as pending, from zero.
    fn attempts(&self) -> Result<Option<u64>, Error> {
        match std::fs::read(self.side("swap")) {
            Ok(b) => Ok(Some(
                String::from_utf8_lossy(&b).trim().parse().unwrap_or(0),
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Self::io("swap marker", e)),
        }
    }

    /// Writes a side file so that a crash leaves the old or the new content, never a torn one.
    fn put(&self, ext: &str, bytes: &[u8]) -> Result<(), Error> {
        let tmp = self.side(&format!("{ext}.tmp"));
        std::fs::File::create(&tmp)
            .and_then(|mut f| {
                f.write_all(bytes)?;
                f.sync_all()
            })
            .and_then(|()| std::fs::rename(&tmp, self.side(ext)))
            .map_err(|e| Self::io(ext, e))
    }

    fn drop_marker(&self) -> Result<(), Error> {
        std::fs::remove_file(self.side("swap")).map_err(|e| Self::io("swap marker", e))
    }

    /// Gives the current exe a second name, `<exe>.<ext>`, without ever moving it away.
    fn keep_exe(&self, ext: &str) -> Result<(), Error> {
        let dst = self.side(ext);
        let current = std::fs::read(&self.exe).map_err(|e| Self::io("read launcher", e))?;
        if std::fs::read(&dst).is_ok_and(|kept| kept == current) {
            return Ok(());
        }
        match std::fs::remove_file(&dst) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(Self::io(ext, e)),
            _ => {}
        }
        // A file system without hard links gets a copy.
        if std::fs::hard_link(&self.exe, &dst).is_ok() {
            return Ok(());
        }
        self.put(ext, &current)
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
        // A staged file beside a marker reads as "swap never happened" (see [`Swap::recover`]).
        if self.attempts()?.is_some() && !self.side("new").is_file() {
            return Err(Error::Store("a launcher swap is still unconfirmed".into()));
        }
        self.put("version", m.version.as_bytes())?;
        self.put("new", bytes)
    }

    /// Swaps the staged exe in. The exe path always holds a whole exe: the old one is kept
    /// under `launcher.prev` by a second name, the marker is written, then one rename replaces
    /// the exe. A refused rename leaves the old exe in place. The caller then exits so the
    /// service manager starts the new exe.
    pub fn swap(&self) -> Result<(), Error> {
        let new = self.side("new");
        if !new.is_file() {
            return Err(Error::Store("no staged launcher".into()));
        }
        self.keep_exe("prev")?;
        self.put("swap", b"0")?;
        std::fs::rename(&new, &self.exe).map_err(|e| {
            // Should this fail too, `recover` drops the marker: `launcher.new` is still there.
            let _ = self.drop_marker();
            Self::io("replace launcher", e)
        })
    }

    /// Run first on every start of the (possibly new) launcher: counts the start, and after
    /// [`MAX_SWAP_ATTEMPTS`] unconfirmed starts restores `launcher.prev`.
    pub fn recover(&self) -> Result<SwapRecovery, Error> {
        let Some(n) = self.attempts()? else {
            return Ok(SwapRecovery::Clean);
        };
        // The replace is one rename, so a staged exe still on disk means it never happened.
        if self.side("new").is_file() {
            self.drop_marker()?;
            return Ok(SwapRecovery::Clean);
        }
        if n >= MAX_SWAP_ATTEMPTS {
            let prev = self.side("prev");
            if !prev.is_file() {
                self.drop_marker()?;
                return Ok(SwapRecovery::Clean);
            }
            // Remembered first: a crash after the replace must not let the next poll install
            // the same bad exe again.
            match std::fs::read(self.side("version")) {
                Ok(v) => self.put("rejected", &v)?,
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(Self::io("staged version", e)),
            }
            self.keep_exe("bad")?;
            std::fs::rename(&prev, &self.exe).map_err(|e| Self::io("restore launcher.prev", e))?;
            self.drop_marker()?;
            return Ok(SwapRecovery::RestoredPrevious);
        }
        self.put("swap", (n + 1).to_string().as_bytes())?;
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
        if !matches!(self.attempts(), Ok(None)) && !self.side("new").is_file() {
            // Failure only weakens the repeat-swap guard; the confirm itself must still happen.
            if let Err(e) = std::fs::rename(self.side("version"), self.side("installed")) {
                crate::servicelog::line(&format!("cannot record the installed launcher: {e}"));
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
    if m.product != PRODUCT || m.channel != channel {
        return Err(Error::Manifest(
            "manifest is for another product or channel".into(),
        ));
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
