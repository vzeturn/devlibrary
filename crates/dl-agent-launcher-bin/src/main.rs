//! `dl-agent-launcher`: the install-once Windows service of dl-agent 2.0 (ADR 0016).
//!
//! Start-up: adopt the 1.x identity (never enroll), recover from a boot loop, install the
//! embedded payload once (migration release), then supervise the payload child process
//! until the service is stopped. Hub update polling (`hub-updates` feature, default off)
//! runs inside the supervisor loop.

mod adapters;
mod hub_http;

use std::path::{Path, PathBuf};

use adapters::{AliveFileProbe, ProcessRunner, SystemEnv};
use dl_agent_launcher::boot::{BootMarker, Recovery};
use dl_agent_launcher::manifest::TrustedKeys;
use dl_agent_launcher::poll::{self, Poller};
use dl_agent_launcher::store::FsStore;
use dl_agent_launcher::supervisor::{Event, Policy};
use dl_agent_launcher::{Error, bootstrap, identity, selfupdate, supervisor};
use dl_winsvc::StopSignal;

const SERVICE: &str = "dl-agent";

#[cfg(feature = "embed-payload")]
static PAYLOAD: Option<(&str, &[u8])> = Some((
    env!("DL_LAUNCHER_PAYLOAD_VERSION"),
    include_bytes!(env!("DL_LAUNCHER_PAYLOAD")),
));
#[cfg(not(feature = "embed-payload"))]
static PAYLOAD: Option<(&str, &[u8])> = None;

fn data_dir(args: &[String]) -> PathBuf {
    if let Some(i) = args.iter().position(|a| a == "--data")
        && let Some(d) = args.get(i + 1)
    {
        return PathBuf::from(d);
    }
    if let Ok(d) = std::env::var("DL_AGENT_DATA") {
        return PathBuf::from(d);
    }
    let base = std::env::var("ProgramData").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("dl-agent")
}

fn log(msg: &str) {
    eprintln!("dl-agent-launcher: {msg}");
}

/// Hub polling is compiled out unless the `hub-updates` feature is on (default off).
const UPDATES_ENABLED: bool = cfg!(feature = "hub-updates");

/// Launcher self-update stays off until the live Windows rollback test has passed.
const SELF_UPDATE_ENABLED: bool = false;

/// The hub client and the embedded release keys; `None` (with the reason logged) keeps the
/// payload running without updates.
fn hub(data: &Path) -> Option<(hub_http::HttpHub, TrustedKeys)> {
    if !UPDATES_ENABLED {
        return None;
    }
    let keys = TrustedKeys::default().with_list(option_env!("DL_AGENT_RELEASE_KEYS").unwrap_or(""));
    let keys = match keys {
        Ok(k) if !k.is_empty() => k,
        Ok(_) => {
            log("updates off: no release key embedded in this build");
            return None;
        }
        Err(e) => {
            log(&format!("updates off: {e}"));
            return None;
        }
    };
    match dl_agent::identity::Identity::load(data) {
        Ok(id) => {
            let transport = Box::new(dl_agent::hub::HttpTransport::new());
            let client = dl_agent::hub::HubClient::new(transport, id);
            Some((hub_http::HttpHub(client), keys))
        }
        Err(e) => {
            log(&format!("updates off: identity: {e}"));
            None
        }
    }
}

fn poller(data: &Path, exe: Option<&Path>) -> Poller<hub_http::HttpHub> {
    let (hub, trusted) = match hub(data) {
        Some((h, k)) => (Some(h), k),
        None => (None, TrustedKeys::default()),
    };
    Poller {
        hub,
        trusted,
        channel: std::env::var("DL_LAUNCHER_CHANNEL").unwrap_or_else(|_| "stable".into()),
        data: data.to_path_buf(),
        swap: exe.map(selfupdate::Swap::new),
        launcher_version: env!("CARGO_PKG_VERSION").into(),
        self_update: SELF_UPDATE_ENABLED,
        log,
        next_ms: 0,
    }
}

fn supervise(data: &std::path::Path, stop: StopSignal) -> Result<(), Error> {
    let who = identity::adopt(data)?;
    log(&format!(
        "adopted identity {} ({}/{})",
        who.agent_id, who.tenant, who.site
    ));
    let exe = std::env::current_exe().ok();
    if let Some(exe) = &exe {
        // No swap marker exists unless self-update ran (flagged off), so this is a no-op today.
        if selfupdate::Swap::new(exe).recover()? == selfupdate::SwapRecovery::RestoredPrevious {
            log("unconfirmed launcher update: restored the previous exe, exiting for restart");
            // Non-zero exit so the service manager's failure action restarts the restored exe.
            return Err(Error::Store("restored previous launcher; restart".into()));
        }
    }
    let mut store = FsStore::open(data)?;
    let marker = BootMarker::new(data);
    match marker.recover(&mut store)? {
        Recovery::RolledBack { from, to } => {
            log(&format!("boot loop: rolled back {from} to {to}"));
            if UPDATES_ENABLED && let Err(e) = poll::reject(data, &from) {
                log(&format!("cannot remember rolled back {from}: {e}"));
            }
        }
        Recovery::NoPrevious => log("boot loop suspected but no previous payload"),
        Recovery::Clean => {}
    }
    if let Some((version, bytes)) = PAYLOAD
        && let Some(v) = bootstrap::install_embedded(&mut store, version, bytes)?
    {
        log(&format!("installed embedded payload {v}"));
    }
    let probe_store = FsStore::open(data)?;
    let mut runner = ProcessRunner {
        payload_path: Box::new(move |v| probe_store.payload_path(v)),
        data_dir: data.to_path_buf(),
        last: None,
    };
    let mut probe = AliveFileProbe {
        data_dir: data.to_path_buf(),
        stale_after: std::time::Duration::from_secs(90),
        grace_ms: 15_000,
    };
    let mut env = SystemEnv::new(stop);
    let mut events: Vec<Event> = Vec::new();
    let mut updates = poller(data, exe.as_deref());
    supervisor::run_with_updates(
        &mut store,
        &marker,
        &mut runner,
        &mut probe,
        &mut env,
        &mut updates,
        &Policy::default(),
        &mut events,
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = data_dir(&args);
    let code = if dl_winsvc::is_service_process().unwrap_or(false) {
        let result = dl_winsvc::run_service_with_exit_code(SERVICE, move |stop| {
            match supervise(&data, stop) {
                Ok(()) => 0,
                Err(e) => {
                    log(&e.to_string());
                    1
                }
            }
        });
        match result {
            Ok(()) => 0,
            Err(e) => {
                log(&format!("service dispatcher failed: {e}"));
                1
            }
        }
    } else {
        match supervise(&data, StopSignal::new()) {
            Ok(()) => 0,
            Err(e) => {
                log(&e.to_string());
                2
            }
        }
    };
    std::process::exit(code);
}
