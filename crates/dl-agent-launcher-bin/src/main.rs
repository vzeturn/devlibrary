//! `dl-agent-launcher`: the install-once Windows service of dl-agent 2.0 (ADR 0016).
//!
//! Start-up: adopt the 1.x identity (never enroll), recover from a boot loop, install the
//! embedded payload once (migration release), then supervise the payload child process
//! until the service is stopped. Hub update polling (payload, launcher) runs only when
//! `<data>/launcher.json` turns a flag on; every flag defaults to off.

mod adapters;
mod hub;

use std::path::PathBuf;

use adapters::{AliveFileProbe, ProcessRunner, SystemEnv};
use dl_agent_launcher::boot::{BootMarker, Recovery};
use dl_agent_launcher::config::{HUB_PRODUCT, LauncherConfig};
use dl_agent_launcher::keys::trusted_from_spec;
use dl_agent_launcher::maintenance::{ConfirmOnly, Maintenance};
use dl_agent_launcher::store::FsStore;
use dl_agent_launcher::supervisor::{Event, Policy};
use dl_agent_launcher::{Error, bootstrap, identity, selfupdate, supervisor};
use dl_winsvc::StopSignal;

const SERVICE: &str = "dl-agent";

/// Release public keys compiled in (DL_AGENT_RELEASE_KEYS="rel-20xx:base64,..."); none means
/// every update is refused.
const RELEASE_KEYS: &str = match option_env!("DL_AGENT_RELEASE_KEYS") {
    Some(k) => k,
    None => "",
};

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

fn supervise(data: &std::path::Path, stop: StopSignal) -> Result<(), Error> {
    let who = identity::adopt(data)?;
    log(&format!(
        "adopted identity {} ({}/{})",
        who.agent_id, who.tenant, who.site
    ));
    if let Ok(exe) = std::env::current_exe() {
        // No swap marker exists unless self-update ran (flagged off), so this is a no-op today.
        if selfupdate::Swap::new(&exe).recover()? == selfupdate::SwapRecovery::RestoredPrevious {
            log("unconfirmed launcher update: restored the previous exe, exiting for restart");
            // Non-zero exit so the service manager's failure action restarts the restored exe.
            return Err(Error::Store("restored previous launcher; restart".into()));
        }
    }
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
    let probe_store = FsStore::open(data)?;
    let mut runner = ProcessRunner {
        payload_path: Box::new(move |v| probe_store.payload_path(v)),
        data_dir: data.to_path_buf(),
    };
    let mut probe = AliveFileProbe {
        data_dir: data.to_path_buf(),
        stale_after: std::time::Duration::from_secs(90),
        grace_ms: 15_000,
    };
    let mut env = SystemEnv::new(stop);
    let mut events: Vec<Event> = Vec::new();
    let exe = std::env::current_exe().map_err(|e| Error::Store(e.to_string()))?;
    let swap = selfupdate::Swap::new(&exe);
    let cfg = LauncherConfig::load(data).unwrap_or_else(|e| {
        log(&format!("{e}; hub updates stay off"));
        LauncherConfig::default()
    });
    if !cfg.polling() {
        // Confirms a swapped launcher on the first healthy payload (no-op without a swap marker).
        let mut hooks = ConfirmOnly { swap };
        return supervisor::run_with(
            &mut store,
            &marker,
            &mut runner,
            &mut probe,
            &mut env,
            &Policy::default(),
            &mut events,
            &mut hooks,
        );
    }
    let hub = hub::HttpHub::open(data)?;
    let trusted = trusted_from_spec(RELEASE_KEYS)?;
    let now = dl_agent_launcher::supervisor::Env::now_ms(&env);
    let mut hooks = Maintenance::new(
        &hub,
        &trusted,
        swap,
        HUB_PRODUCT,
        &cfg.channel,
        env!("CARGO_PKG_VERSION"),
        cfg.interval_s.saturating_mul(1000),
        now,
    );
    hooks.payload_updates = cfg.payload_updates;
    hooks.launcher_updates = cfg.launcher_updates;
    hooks.launcher_required = cfg.launcher_required;
    log(&format!(
        "hub updates on: payload={} launcher={} channel={}",
        cfg.payload_updates, cfg.launcher_updates, cfg.channel
    ));
    supervisor::run_with(
        &mut store,
        &marker,
        &mut runner,
        &mut probe,
        &mut env,
        &Policy::default(),
        &mut events,
        &mut hooks,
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
