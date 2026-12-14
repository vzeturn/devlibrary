//! Verbs of the 1.x command line that reach the launcher at the 1.x exe path (the watchdog
//! task, `status`, `--version`, ...): the current payload answers them. No boot is counted
//! and nothing is supervised here.

use std::path::Path;
use std::process::Command;

use dl_agent::launcher_env::LAUNCHER_EXE_VAR;
use dl_agent_launcher::store::{FsStore, Store};
use dl_agent_launcher::{Error, bootstrap};

/// Runs the payload with `args` and returns its exit code (1 when it cannot be run).
pub fn run(data: &Path, args: &[String], embedded: Option<(&str, &[u8])>) -> i32 {
    match forward(data, args, embedded) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dl-agent launcher: {e}");
            1
        }
    }
}

fn forward(data: &Path, args: &[String], embedded: Option<(&str, &[u8])>) -> Result<i32, Error> {
    let mut store = FsStore::open(data)?;
    // The watchdog can fire before the service's first start under the launcher.
    if let Some((version, bytes)) = embedded {
        bootstrap::install_embedded(&mut store, version, bytes)?;
    }
    let version = store
        .current()
        .ok_or_else(|| Error::Store("no payload installed yet".into()))?;
    let exe = std::env::current_exe().map_err(|e| Error::Process(e.to_string()))?;
    let status = Command::new(store.payload_path(&version))
        .args(args)
        .env(LAUNCHER_EXE_VAR, exe)
        .status()
        .map_err(|e| Error::Process(format!("start payload {version}: {e}")))?;
    Ok(status.code().unwrap_or(1))
}
