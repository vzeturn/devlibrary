//! Supervisor hooks: confirm a swapped launcher after the first healthy payload, and poll the
//! hub for payload and launcher updates. Both update paths are off unless enabled; with
//! everything off the hooks touch nothing (1.4.x and stable users see no change).

use crate::Error;
use crate::manifest::{Kind, TrustedKeys};
use crate::selfupdate::{SelfUpdate, Swap, check_and_swap};
use crate::store::Store;
use crate::update::{Health, Hub, Outcome, Updater};

/// What a poll changed.
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    /// Nothing to do.
    Idle,
    /// A new payload is current: restart the child on it.
    PayloadChanged(String),
    /// A new launcher exe is swapped in: stop and exit so the service manager restarts it.
    LauncherSwapped(String),
}

/// Hooks the supervisor calls while a payload runs.
pub trait Hooks<S: Store> {
    /// First healthy probe of a run of `version`.
    fn confirmed(&mut self, _version: &str) -> Result<(), Error> {
        Ok(())
    }
    /// Called on every healthy probe; implementations rate-limit themselves.
    fn poll(&mut self, _store: &mut S, _now_ms: u64) -> Result<Poll, Error> {
        Ok(Poll::Idle)
    }
}

/// No hooks.
pub struct NoHooks;
impl<S: Store> Hooks<S> for NoHooks {}

/// Confirms a swapped launcher on the first healthy payload; nothing else (no hub needed).
pub struct ConfirmOnly {
    /// Swap of the running launcher exe.
    pub swap: Swap,
}
impl<S: Store> Hooks<S> for ConfirmOnly {
    fn confirmed(&mut self, _version: &str) -> Result<(), Error> {
        self.swap.confirm();
        Ok(())
    }
}

/// The supervisor judges payload health (probe, crash rollback), so activation needs no
/// separate check here.
struct SupervisorJudges;
impl Health for SupervisorJudges {
    fn healthy(&self, _version: &str) -> bool {
        true
    }
}

/// Hub polling plus swap confirmation.
pub struct Maintenance<'a, H: Hub> {
    /// Hub port.
    pub hub: &'a H,
    /// Trusted release keys.
    pub trusted: &'a TrustedKeys,
    /// Swap of the running launcher exe.
    pub swap: Swap,
    /// Product name manifests must carry.
    pub product: &'a str,
    /// Channel.
    pub channel: &'a str,
    /// Running launcher version.
    pub launcher_version: &'a str,
    /// Payload update flag.
    pub payload_updates: bool,
    /// Launcher self-update flag (default off).
    pub launcher_updates: bool,
    /// Passed to `selfupdate::plan` (only a required release replaces the launcher).
    pub launcher_required: bool,
    /// Poll period.
    pub interval_ms: u64,
    /// Replay guard for payload manifests.
    pub last_published: u64,
    next_at: u64,
}

impl<'a, H: Hub> Maintenance<'a, H> {
    /// First poll happens one interval after start.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hub: &'a H,
        trusted: &'a TrustedKeys,
        swap: Swap,
        product: &'a str,
        channel: &'a str,
        launcher_version: &'a str,
        interval_ms: u64,
        now_ms: u64,
    ) -> Self {
        Maintenance {
            hub,
            trusted,
            swap,
            product,
            channel,
            launcher_version,
            payload_updates: false,
            launcher_updates: false,
            launcher_required: true,
            interval_ms,
            last_published: 0,
            next_at: now_ms.saturating_add(interval_ms),
        }
    }
}

impl<H: Hub, S: Store> Hooks<S> for Maintenance<'_, H> {
    fn confirmed(&mut self, _version: &str) -> Result<(), Error> {
        self.swap.confirm();
        Ok(())
    }

    fn poll(&mut self, store: &mut S, now_ms: u64) -> Result<Poll, Error> {
        if !(self.payload_updates || self.launcher_updates) || now_ms < self.next_at {
            return Ok(Poll::Idle);
        }
        // Scheduled first so a failing hub is retried next interval, not every probe.
        self.next_at = now_ms.saturating_add(self.interval_ms);
        let mut failed = None;
        let mut switched = false;
        if self.payload_updates {
            let before = store.current();
            let mut up = Updater {
                hub: self.hub,
                store: &mut *store,
                health: &SupervisorJudges,
                trusted: self.trusted,
                product: self.product,
                kind: Kind::Payload,
                channel: self.channel,
                last_published: self.last_published,
            };
            let out = up.check();
            self.last_published = up.last_published;
            match out {
                // The launcher check waits for the next interval: one cause per failure.
                Ok(Outcome::Applied(v)) => return Ok(Poll::PayloadChanged(v)),
                Ok(Outcome::UpToDate) => {}
                // A broken payload release must not block the launcher fix for it.
                Err(e) => {
                    switched = store.current() != before;
                    failed = Some(e);
                }
            }
        }
        let launcher = check_and_swap(
            self.launcher_updates,
            self.hub,
            &self.swap,
            self.trusted,
            self.launcher_version,
            self.channel,
            self.launcher_required,
            switched,
        );
        match (launcher, failed) {
            (Ok(SelfUpdate::Swapped(v)), failed) => {
                if let Some(e) = failed {
                    crate::servicelog::line(&format!("payload update failed: {e}"));
                }
                Ok(Poll::LauncherSwapped(v))
            }
            (Ok(SelfUpdate::Skipped(_)), None) => Ok(Poll::Idle),
            (Ok(SelfUpdate::Skipped(_)), Some(e)) => Err(e),
            (Err(e), failed) => {
                if let Some(p) = failed {
                    crate::servicelog::line(&format!("payload update failed: {p}"));
                }
                Err(e)
            }
        }
    }
}
