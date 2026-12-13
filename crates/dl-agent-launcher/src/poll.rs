//! The hub poll loop: due checks for payload, content and launcher updates, run by the
//! supervisor through [`Updates`]. With no hub (the default build) nothing is fetched and
//! nothing on disk changes; only the self-swap confirmation runs, a no-op without a swap.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::manifest::{Kind, PackageManifest, TrustedKeys};
use crate::selfupdate::{self, SelfUpdate, Swap};
use crate::store::{FsStore, Store};
use crate::supervisor::{Polled, Updates};
use crate::update::{Health, Hub, Outcome, Updater};

/// Time between update checks.
pub const POLL_INTERVAL_MS: u64 = 300_000;

/// What to poll with.
pub struct Poller<H: Hub> {
    /// The hub; `None` switches updates off.
    pub hub: Option<H>,
    /// Trusted release keys.
    pub trusted: TrustedKeys,
    /// Release channel.
    pub channel: String,
    /// Data directory (content store, replay guard, rejected versions).
    pub data: PathBuf,
    /// The launcher exe, for the self-swap marker and self-update.
    pub swap: Option<Swap>,
    /// Version of the running launcher.
    pub launcher_version: String,
    /// Launcher self-update; stays off until the live Windows rollback test passed.
    pub self_update: bool,
    /// Service log.
    pub log: fn(&str),
    /// Next due time; 0 = at the first poll.
    pub next_ms: u64,
}

/// The new payload is judged by the supervisor's probation after the switch (it rolls back a
/// version that never gets healthy), so the updater accepts it here.
struct Probation;

impl Health for Probation {
    fn healthy(&self, _version: &str) -> bool {
        true
    }
}

/// Hides releases of versions that were already rolled back on this machine.
struct SkipRejected<'a, H: Hub> {
    hub: &'a H,
    trusted: &'a TrustedKeys,
    rejected: Vec<String>,
    published: Cell<u64>,
}

impl<H: Hub> Hub for SkipRejected<'_, H> {
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error> {
        let Some(text) = self.hub.manifest(kind, channel)? else {
            return Ok(None);
        };
        let m = PackageManifest::open(&text, self.trusted)?;
        self.published.set(m.published_at);
        Ok((!self.rejected.contains(&m.version)).then_some(text))
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.hub.download(url)
    }
}

/// Lines of a small state file; a missing file is empty.
fn read_lines(path: &Path) -> Result<Vec<String>, Error> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(t.lines().map(str::to_string).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(Error::Store(format!("read {}: {e}", path.display()))),
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| Error::Store(format!("write {}: {e}", path.display())))
}

fn rejected_file(data: &Path) -> PathBuf {
    data.join("rejected-payloads")
}

/// Records a rolled-back payload version so no later poll installs it again.
pub fn reject(data: &Path, version: &str) -> Result<(), Error> {
    let path = rejected_file(data);
    let mut all = read_lines(&path)?;
    if !all.iter().any(|v| v == version) {
        all.push(version.to_string());
        write_atomic(&path, &all.join("\n"))?;
    }
    Ok(())
}

impl<H: Hub> Poller<H> {
    /// One check of one kind; returns the version that became current.
    fn check<S: Store>(&self, hub: &H, store: &mut S, kind: Kind) -> Result<Option<String>, Error> {
        let guard = self.data.join(format!("last-published-{}", kind.as_str()));
        let last_published = match read_lines(&guard)?.first() {
            Some(l) => l
                .parse()
                .map_err(|_| Error::Store(format!("bad {}", guard.display())))?,
            None => 0,
        };
        let rejected = if kind == Kind::Payload {
            read_lines(&rejected_file(&self.data))?
        } else {
            Vec::new()
        };
        let hub = SkipRejected {
            hub,
            trusted: &self.trusted,
            rejected,
            published: Cell::new(0),
        };
        let outcome = Updater {
            hub: &hub,
            store,
            health: &Probation,
            trusted: &self.trusted,
            product: "dl-agent",
            kind,
            channel: &self.channel,
            last_published,
        }
        .check()?;
        match outcome {
            Outcome::UpToDate => Ok(None),
            Outcome::Applied(v) => {
                write_atomic(&guard, &hub.published.get().to_string())?;
                Ok(Some(v))
            }
        }
    }

    fn note<T>(&self, what: &str, result: Result<T, Error>) -> Option<T> {
        result
            .map_err(|e| (self.log)(&format!("{what} update check: {e}")))
            .ok()
    }

    /// Content, then payload, then (flagged) the launcher. A failure is logged and leaves
    /// the running versions alone.
    fn run_checks<S: Store>(&self, hub: &H, store: &mut S) -> Polled {
        let content = FsStore::open_kind(&self.data, Kind::Content)
            .and_then(|mut s| self.check(hub, &mut s, Kind::Content));
        if let Some(Some(v)) = self.note("content", content) {
            (self.log)(&format!("content {v} installed"));
        }
        let payload = self.check(hub, store, Kind::Payload);
        if let Some(Some(v)) = self.note("payload", payload) {
            (self.log)(&format!("payload {v} installed, restarting on it"));
            return Polled::Switched(v);
        }
        if let Some(swap) = &self.swap {
            let done = selfupdate::check_and_swap(
                self.self_update,
                hub,
                swap,
                &self.trusted,
                &self.launcher_version,
                &self.channel,
                false,
                false,
            );
            if let Some(SelfUpdate::Swapped(v)) = self.note("launcher", done) {
                (self.log)(&format!("launcher {v} swapped in, restarting"));
                return Polled::Restart;
            }
        }
        Polled::Nothing
    }
}

impl<H: Hub, S: Store> Updates<S> for Poller<H> {
    fn confirmed(&mut self) {
        if let Some(swap) = &self.swap {
            swap.confirm();
        }
    }

    fn poll(&mut self, store: &mut S, now_ms: u64) -> Polled {
        let Some(hub) = &self.hub else {
            return Polled::Nothing;
        };
        if now_ms < self.next_ms {
            return Polled::Nothing;
        }
        let done = self.run_checks(hub, store);
        self.next_ms = now_ms.saturating_add(POLL_INTERVAL_MS);
        done
    }

    fn rolled_back(&mut self, version: &str) {
        if self.hub.is_some()
            && let Err(e) = reject(&self.data, version)
        {
            (self.log)(&format!("cannot remember rolled back {version}: {e}"));
        }
    }
}
