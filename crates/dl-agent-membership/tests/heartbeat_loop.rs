//! RT-3998: the heartbeat runs on its own loop (a blocked pull does not hold it back) and a
//! hub diagnostics request is answered with a diagnosis, not only logged.

mod support;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dl_agent_membership::heartbeat::{EVERY, Heartbeater};
use dl_agent_membership::hub::gate::TokenGate;
use dl_agent_membership::hub::{HubApi, HubClient, HubError};
use dl_agent_membership::identity::Tracker;
use dl_agent_membership::module::TOKEN_RETRY;
use dl_agent_membership::module::state::Shared;
use dl_agent_membership::sync::{SyncSettings, SyncWorker};
use support::{FakeHub, FakeSmile, HOTEL, TOKEN};

const VERSION: &str = "dl-agent/test";

fn client(hub: &FakeHub) -> Arc<dyn HubApi> {
    Arc::new(
        HubClient::new(
            &hub.url(),
            TOKEN,
            HOTEL.parse().unwrap(),
            VERSION,
            Arc::new(TokenGate::new(TOKEN_RETRY)),
        )
        .unwrap(),
    )
}

fn beater(hub: Arc<dyn HubApi>, smile: &Arc<FakeSmile>) -> Heartbeater {
    Heartbeater::new(
        hub,
        smile.clone(),
        Arc::new(Tracker::new(smile.clone())),
        Arc::new(Shared::default()),
        EVERY,
        vec!["availability".into()],
        VERSION,
    )
}

#[test]
fn a_hub_diagnose_request_is_answered_with_a_diagnosis() {
    let hub = FakeHub::start();
    hub.reply_with(
        "/api/agent/heartbeat",
        200,
        &[("X-MM-Run-Diagnostics", "1")],
        "",
    );
    let smile = Arc::new(FakeSmile::default());
    let mut hb = beater(client(&hub), &smile);
    hb.tick(Instant::now()).unwrap();
    let sent = hub.to("/api/agent/heartbeat");
    assert_eq!(sent.len(), 2, "heartbeat, then the diagnosis");
    let first = dl_json::parse(&sent[0].body).unwrap();
    assert!(first.get("Diagnostics").is_none_or(|d| d.is_null()));
    let second = dl_json::parse(&sent[1].body).unwrap();
    let d = second.get("Diagnostics").expect("Diagnostics");
    assert!(!d.is_null());
    assert!(d.get("Checks").is_some(), "{}", sent[1].body);
}

#[test]
fn a_revoked_token_is_reported_once_and_the_heartbeat_backs_off() {
    let hub = FakeHub::start();
    hub.reply_with(
        "/api/agent/heartbeat",
        401,
        &[("X-MM-Agent-Auth-Error", "AGENT_TOKEN_REJECTED")],
        "",
    );
    let smile = Arc::new(FakeSmile::default());
    let shared = Arc::new(Shared::default());
    let mut hb = Heartbeater::new(
        client(&hub),
        smile.clone(),
        Arc::new(Tracker::new(smile.clone())),
        shared.clone(),
        EVERY,
        vec!["availability".into()],
        VERSION,
    );
    let t0 = Instant::now();
    let wait = hb.cycle(t0);
    assert_eq!(wait, TOKEN_RETRY.max(EVERY), "backs off per retry_in");
    hb.cycle(t0 + EVERY);
    assert!(shared.health().auth_rejected);
    let auth: Vec<_> = shared
        .take_reports()
        .into_iter()
        .filter(|p| p.code == dl_agent_membership::module::state::codes::AUTH_FAILED)
        .collect();
    assert_eq!(auth.len(), 1, "one AUTH_FAILED for two rejected beats");
}

/// Delegates to the real client, but a pull waits until released.
struct Blocked {
    inner: Arc<dyn HubApi>,
    release: Mutex<mpsc::Receiver<()>>,
    entered: mpsc::Sender<()>,
}

impl HubApi for Blocked {
    fn heartbeat(&self, hb: &dl_agent_membership::wire::Heartbeat) -> Result<bool, HubError> {
        self.inner.heartbeat(hb)
    }
    fn sync_config(&self) -> Result<dl_agent_membership::wire::parse::SyncConfig, HubError> {
        self.inner.sync_config()
    }
    fn pull_jobs(&self, max: u32) -> Result<Vec<dl_agent_membership::wire::parse::Job>, HubError> {
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        self.inner.pull_jobs(max)
    }
    fn post_availability(
        &self,
        req: &dl_agent_membership::wire::AvailabilityRequest,
    ) -> Result<(), HubError> {
        self.inner.post_availability(req)
    }
    fn post_room_inventory(
        &self,
        req: &dl_agent_membership::wire::RoomInventoryRequest,
    ) -> Result<(), HubError> {
        self.inner.post_room_inventory(req)
    }
    fn post_room_types(
        &self,
        req: &dl_agent_membership::wire::RoomTypeCatalogRequest,
    ) -> Result<(), HubError> {
        self.inner.post_room_types(req)
    }
    fn post_folio_observations(
        &self,
        observations: &[dl_agent_membership::wire::FolioObservation],
        agent_version: &str,
        fingerprint: Option<&str>,
    ) -> Result<dl_agent_membership::wire::parse::ObservationResult, HubError> {
        self.inner
            .post_folio_observations(observations, agent_version, fingerprint)
    }
    fn ack_job(&self, ack: &dl_agent_membership::jobs::result::Ack) -> Result<(), HubError> {
        self.inner.ack_job(ack)
    }
}

#[test]
fn a_blocked_pull_does_not_hold_the_30s_heartbeat() {
    let hub = FakeHub::start();
    let smile = Arc::new(FakeSmile::default());
    let (release_tx, release_rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let blocked: Arc<dyn HubApi> = Arc::new(Blocked {
        inner: client(&hub),
        release: Mutex::new(release_rx),
        entered: entered_tx,
    });
    let mut sync = SyncWorker::new(
        blocked.clone(),
        smile.clone(),
        Arc::new(Tracker::new(smile.clone())),
        Arc::new(Shared::default()),
        SyncSettings {
            pull_jobs: true,
            max_jobs_per_pull: 20,
            heartbeat: Duration::from_secs(30),
            capabilities: vec![],
        },
        VERSION,
    )
    .without_heartbeat();
    let t0 = Instant::now();
    let pull = std::thread::spawn(move || sync.cycle(t0));
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the pull started");

    let mut hb = beater(client(&hub), &smile);
    assert_eq!(hb.cycle(t0), EVERY);
    assert_eq!(hub.to("/api/agent/heartbeat").len(), 1);
    hb.cycle(t0 + Duration::from_secs(29));
    assert_eq!(hub.to("/api/agent/heartbeat").len(), 1, "not due at 29 s");
    hb.cycle(t0 + Duration::from_secs(30));
    assert_eq!(hub.to("/api/agent/heartbeat").len(), 2, "due at 30 s");
    hb.cycle(t0 + Duration::from_secs(60));
    assert_eq!(hub.to("/api/agent/heartbeat").len(), 3, "due at 60 s");
    assert!(!pull.is_finished(), "the pull is still blocked");

    release_tx.send(()).unwrap();
    pull.join().unwrap();
}
