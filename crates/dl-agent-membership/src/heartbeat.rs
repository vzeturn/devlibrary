//! The heartbeat on its own loop (RT-3998): every `HeartbeatSeconds` (30 s) whatever the
//! job pump or pull is doing, as the .NET agent's separate heartbeat timer. A hub request
//! for a SMILE diagnosis is answered in the next heartbeat's `Diagnostics`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_agent::report::Severity;
use dl_time::OffsetDateTime;
use dl_winsvc::StopSignal;

use crate::diagnose::{self, Diagnosis};
use crate::hub::{HubApi, HubError};
use crate::identity::{self, Refresh, Tracker};
use crate::log::{self, V};
use crate::module::state::{Shared, codes};
use crate::smile::{SmileHealth, hotel_offset};
use crate::wire::Heartbeat;

/// `HeartbeatSeconds`: the cadence of the heartbeat loop.
pub const EVERY: Duration = Duration::from_secs(30);

/// Sends heartbeats; one per enrolled run, on its own thread (or inline in a test).
pub struct Heartbeater {
    hub: Arc<dyn HubApi>,
    smile: Arc<dyn SmileHealth>,
    tracker: Arc<Tracker>,
    shared: Arc<Shared>,
    every: Duration,
    capabilities: Vec<String>,
    agent_version: String,
    last: Option<Instant>,
    smile_was_ok: bool,
}

impl std::fmt::Debug for Heartbeater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Heartbeater")
            .field("every", &self.every)
            .finish_non_exhaustive()
    }
}

impl Heartbeater {
    /// A heartbeater beating every `every`.
    pub fn new(
        hub: Arc<dyn HubApi>,
        smile: Arc<dyn SmileHealth>,
        tracker: Arc<Tracker>,
        shared: Arc<Shared>,
        every: Duration,
        capabilities: Vec<String>,
        agent_version: &str,
    ) -> Heartbeater {
        Heartbeater {
            hub,
            smile,
            tracker,
            shared,
            every,
            capabilities,
            agent_version: agent_version.to_owned(),
            last: None,
            smile_was_ok: true,
        }
    }

    /// Runs until `stop` fires.
    pub fn run(&mut self, stop: &StopSignal) {
        while !stop.is_stopped() {
            let wait = self.cycle(Instant::now());
            if stop.wait_timeout(wait) {
                break;
            }
        }
    }

    /// One turn: sends when due; returns how long to wait. A failed send is logged and tried
    /// again at the next beat (the sync loop owns the hub back-off and the 401 report).
    pub fn cycle(&mut self, now: Instant) -> Duration {
        match self.tick(now) {
            Ok(()) => self.every,
            Err(e) => {
                let mut wait = self.every;
                if let HubError::TokenRejected { retry_in } = &e {
                    // Report once per rejection spell (as sync.rs) and wait out the gate's
                    // retry window instead of probing every beat.
                    if !self.shared.health().auth_rejected {
                        self.report_rejected();
                    }
                    wait = wait.max(*retry_in);
                }
                log::warn("heartbeat failed", &[("error", V::S(&e.to_string()))]);
                self.last = Some(now);
                wait
            }
        }
    }

    /// The hub refused the token: queues the report before the health shows it (the sync
    /// loop does the same for its own calls).
    fn report_rejected(&self) {
        self.shared.report(
            Severity::Error,
            codes::AUTH_FAILED,
            "hub rejected the agent token (401); run membership-enroll on this machine",
            Vec::new(),
        );
        self.shared.update_health(|h| h.auth_rejected = true);
    }

    /// Sends a heartbeat when `every` has passed since the last one (or none went yet).
    ///
    /// # Errors
    /// The hub call failed.
    pub fn tick(&mut self, now: Instant) -> Result<(), HubError> {
        let due = self
            .last
            .is_none_or(|t| now.saturating_duration_since(t) >= self.every);
        if due {
            self.send()?;
            self.last = Some(now);
        }
        Ok(())
    }

    /// `SendHeartbeatAsync`: SMILE probe, identity refresh, then the heartbeat.
    pub fn send(&mut self) -> Result<(), HubError> {
        let smile_ok = self.probe_smile();
        if smile_ok {
            let refresh = self.tracker.refresh_if_due(!self.smile_was_ok);
            self.check_identity(&refresh);
        }
        self.smile_was_ok = smile_ok;
        let hb = self.build_heartbeat(smile_ok, None);
        match self.hub.heartbeat(&hb) {
            Ok(diagnostics_requested) => {
                self.shared.update_stats(|s| {
                    s.heartbeats += 1;
                    s.heartbeat_last = Some(OffsetDateTime::now_utc());
                });
                self.shared.update_health(|h| {
                    h.heartbeat_ok = true;
                    // A 200 clears the rejection: the .NET HubTokenRejectionGate clears on any
                    // successful call (azolo-victory-membership/src/MM.Membership.Agent/Hub/HubTokenRejectionGate.cs:39-40).
                    h.auth_rejected = false;
                });
                if diagnostics_requested {
                    self.send_diagnosis(smile_ok);
                }
                Ok(())
            }
            Err(e) => {
                self.shared.update_stats(|s| s.heartbeat_failures += 1);
                Err(e)
            }
        }
    }

    /// `ProbeSmileAsync`.
    fn probe_smile(&self) -> bool {
        match self.smile.ping() {
            Ok(()) => {
                if self.shared.health().smile_error.is_some() {
                    log::info("SMILE reachable again", &[]);
                }
                self.shared.update_health(|h| h.smile_error = None);
                true
            }
            Err(e) => {
                let msg = e.to_string();
                log::warn("SMILE probe failed", &[("error", V::S(&msg))]);
                self.shared.report(
                    Severity::Warning,
                    codes::SMILE_FAILED,
                    format!("SMILE probe failed: {msg}"),
                    Vec::new(),
                );
                self.shared.update_health(|h| h.smile_error = Some(msg));
                false
            }
        }
    }

    /// Compares the pinned fingerprint with the latest reading (whichever thread read it).
    fn check_identity(&self, refresh: &Refresh) {
        if let Refresh::Failed(e) = refresh {
            log::warn(
                "SMILE identity read failed; previous reading kept",
                &[("error", V::S(e))],
            );
            return;
        }
        let (Some(pinned), Some(seen)) =
            (self.tracker.pinned(), self.tracker.current_fingerprint())
        else {
            return;
        };
        if identity::same_database(&pinned, &seen) {
            if self.shared.scans_paused() {
                log::info("SMILE shows the pinned database again; scans resume", &[]);
            }
            self.shared.update_health(|h| h.identity_changed = None);
            return;
        }
        let why = "SMILE now shows another database than the one pinned at start".to_owned();
        if !self.shared.scans_paused() {
            log::error(&why, &[("pinned", V::S(&pinned)), ("seen", V::S(&seen))]);
        }
        self.shared.report(
            Severity::Critical,
            codes::DB_IDENTITY_CHANGED,
            format!("{why}; scans stopped until it matches again"),
            vec![("pinned", pinned), ("seen", seen)],
        );
        self.shared
            .update_health(|h| h.identity_changed = Some(why));
    }

    fn build_heartbeat(&self, smile_ok: bool, diagnostics: Option<Diagnosis>) -> Heartbeat {
        let scan = self.shared.folio.snapshot();
        Heartbeat {
            agent_version: self.agent_version.clone(),
            pending_jobs: 0,
            smile_ok,
            walk_in_earn_ok: self.shared.walk_in.is_healthy(),
            folio_scan_watermark: scan.map(|s| s.watermark),
            folio_scan_lag_seconds: scan.map(|s| s.lag_seconds),
            folio_scan_at: scan.map(|s| s.scan_at),
            db_identity: self.tracker.current().map(|s| s.identity),
            foreign_activity_age_minutes: self.tracker.foreign_age_minutes(),
            pms_now: self
                .tracker
                .pms_now()
                .map(|t| OffsetDateTime::new(t, hotel_offset())),
            capabilities: Some(self.capabilities.clone()),
            diagnostics,
        }
    }

    /// Runs the diagnosis the hub asked for and sends it back in a second heartbeat
    /// (`Diagnostics` filled). A failed send is logged; the hub asks again on the next beat.
    fn send_diagnosis(&self, smile_ok: bool) {
        let diagnosis = diagnose::run(self.smile.as_ref(), &self.tracker);
        log::info(
            "hub asked for a SMILE diagnostics run; result sent back",
            &[("smile_ok", V::B(diagnosis.smile_ok))],
        );
        let hb = self.build_heartbeat(smile_ok, Some(diagnosis));
        if let Err(e) = self.hub.heartbeat(&hb) {
            log::warn(
                "diagnostics result not delivered",
                &[("error", V::S(&e.to_string()))],
            );
        }
    }
}
