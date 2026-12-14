//! `dl-agent-launcher`: the install-once Windows service of dl-agent 2.0 (ADR 0016).
//!
//! Start-up: adopt the 1.x identity (never enroll), recover from a boot loop, install the
//! embedded payload once (migration release), then supervise the payload child process
//! until the service is stopped. Hub updates run only when `launcher.json` enables them.

mod adapters;
mod forward;
mod hub;

use std::path::PathBuf;

use adapters::{AliveFileProbe, ProcessRunner, SystemEnv};
use dl_agent_launcher::boot::{BootMarker, Recovery};
use dl_agent_launcher::config::LauncherConfig;
use dl_agent_launcher::invocation::{Invocation, classify};
use dl_agent_launcher::maintenance::{ConfirmOnly, Hooks, Maintenance};
use dl_agent_launcher::manifest::{Kind, TrustedKeys};
use dl_agent_launcher::store::FsStore;
use dl_agent_launcher::supervisor::{Env, Event, Policy};
use dl_agent_launcher::{Error, bootstrap, identity, selfupdate, servicelog, supervisor};
use dl_winsvc::StopSignal;

const SERVICE: &str = "dl-agent";
/// Time between hub update checks.
const POLL_MS: u64 = 15 * 60 * 1000;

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
    servicelog::line(msg);
}

/// The signed hub client and release keys; only built when an update path is enabled.
fn online(data: &std::path::Path) -> Result<(hub::HubAdapter, TrustedKeys), Error> {
    let keys = TrustedKeys::embedded()?;
    if keys.is_empty() {
        return Err(Error::Signature("this build has no release keys".into()));
    }
    let id =
        dl_agent::identity::Identity::load(data).map_err(|e| Error::Identity(e.to_string()))?;
    let client = dl_agent::hub::HubClient::new(Box::new(dl_agent::hub::HttpTransport::new()), id);
    Ok((hub::HubAdapter { client }, keys))
}

fn supervise(data: &std::path::Path, stop: StopSignal) -> Result<(), Error> {
    servicelog::init(data);
    log(concat!("launcher ", env!("CARGO_PKG_VERSION"), " starting"));
    let exe = std::env::current_exe().map_err(|e| Error::Store(e.to_string()))?;
    // First, before anything that can fail, so a launcher update that cannot get further is
    // still restored after its failed boots. No marker exists unless self-update ran.
    if selfupdate::Swap::new(&exe).recover()? == selfupdate::SwapRecovery::RestoredPrevious {
        log("unconfirmed launcher update: restored the previous exe, exiting for restart");
        // Non-zero exit so the service manager's failure action restarts the restored exe.
        return Err(Error::Store("restored previous launcher; restart".into()));
    }
    let who = identity::adopt(data)?;
    log(&format!(
        "adopted identity {} ({}/{})",
        who.agent_id, who.tenant, who.site
    ));
    let mut store = FsStore::open(data)?;
    let marker = BootMarker::new(data);
    match marker.recover(&mut store)? {
        Recovery::RolledBack { from, to } => log(&format!("boot loop: rolled back {from} to {to}")),
        Recovery::NoPrevious => log("boot loop suspected but no previous payload"),
        Recovery::Clean => {}
    }
    if let Some((version, bytes)) = PAYLOAD
        && let Some(v) = bootstrap::install_embedded(&mut store, version, bytes)?
    {
        log(&format!("installed embedded payload {v}"));
    }
    let config = LauncherConfig::load(data).unwrap_or_else(|e| {
        log(&format!("{e}; updates stay off"));
        LauncherConfig::default()
    });
    let probe_store = FsStore::open(data)?;
    let mut runner = ProcessRunner {
        payload_path: Box::new(move |v| probe_store.payload_path(v)),
        data_dir: data.to_path_buf(),
        payload_updates: config.payload_updates,
    };
    let mut probe = AliveFileProbe {
        data_dir: data.to_path_buf(),
        // The payload beats once a minute, from the loop that also waits on the hub.
        stale_after: std::time::Duration::from_secs(300),
        grace_ms: 15_000,
    };
    let mut env = SystemEnv::new(stop);
    let mut events: Vec<Event> = Vec::new();
    let started_ms = env.now_ms();
    let mut run = |hooks: &mut dyn Hooks<FsStore>| {
        supervisor::run_with(
            &mut store,
            &marker,
            &mut runner,
            &mut probe,
            &mut env,
            &Policy::default(),
            &mut events,
            hooks,
        )
    };
    // Confirms a swapped launcher on the first healthy payload (no-op without a swap marker).
    let mut confirm_only = ConfirmOnly {
        swap: selfupdate::Swap::new(&exe),
    };
    if !(config.payload_updates || config.launcher_updates || config.content_updates) {
        return run(&mut confirm_only);
    }
    match online(data) {
        Ok((adapter, keys)) => {
            log("updates on: identity key loaded");
            let mut maintenance = Maintenance::new(
                &adapter,
                &keys,
                selfupdate::Swap::new(&exe),
                hub::PRODUCT,
                &config.channel,
                env!("CARGO_PKG_VERSION"),
                POLL_MS,
                started_ms,
            );
            maintenance.payload_updates = config.payload_updates;
            maintenance.launcher_updates = config.launcher_updates;
            if config.content_updates {
                let content = FsStore::open_kind(data, Kind::Content)?;
                run(&mut hub::Logged(hub::ContentPoller {
                    inner: maintenance,
                    hub: &adapter,
                    content,
                    trusted: &keys,
                    product: hub::PRODUCT,
                    channel: &config.channel,
                    interval_ms: POLL_MS,
                    last_published: 0,
                    next_at: started_ms.saturating_add(POLL_MS),
                }))
            } else {
                run(&mut hub::Logged(maintenance))
            }
        }
        Err(e) => {
            log(&format!("updates off, the payload keeps running: {e}"));
            run(&mut confirm_only)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = data_dir(&args);
    match classify(&args) {
        Invocation::Supervise => {}
        Invocation::Relaunch => std::process::exit(dl_agent::relaunch::run(SERVICE)),
        Invocation::Payload => std::process::exit(forward::run(&data, &args, PAYLOAD)),
    }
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
