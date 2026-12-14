//! Std adapters for the supervisor ports: real processes, a heartbeat-file probe, real time.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child as OsChild, Command};
use std::time::{Duration, SystemTime};

use dl_agent::launcher_env::{
    LAUNCHER_EXE_VAR, LAUNCHER_VERSION_VAR, PAYLOAD_UPDATES_VAR, PAYLOAD_VERSION_VAR,
};
use dl_agent_launcher::Error;
use dl_agent_launcher::supervisor::{Child, Env, Probe, Runner};
use dl_winsvc::StopSignal;

/// Payload processes: `<store>/versions/<v>/payload.bin run --data <data>`.
pub struct ProcessRunner {
    /// Path of a version's payload binary.
    pub payload_path: Box<dyn Fn(&str) -> PathBuf>,
    /// Data directory shared with the payload.
    pub data_dir: PathBuf,
    /// The launcher installs payload releases, so the payload must not.
    pub payload_updates: bool,
}

/// A spawned payload.
pub struct Proc(OsChild);

impl Child for Proc {
    fn try_wait(&mut self) -> Result<Option<i32>, Error> {
        self.0
            .try_wait()
            .map(|s| s.map(|s| s.code().unwrap_or(-1)))
            .map_err(|e| Error::Process(format!("wait: {e}")))
    }
    fn kill(&mut self) -> Result<(), Error> {
        // Already-exited is fine; reap either way.
        let _ = self.0.kill();
        let _ = self.0.wait();
        Ok(())
    }
}

impl Runner for ProcessRunner {
    type C = Proc;
    fn spawn(&mut self, version: &str) -> Result<Proc, Error> {
        let exe = (self.payload_path)(version);
        // A heartbeat left by the previous process must not vouch for this one.
        match fs::remove_file(self.data_dir.join("payload.alive")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::Process(format!("drop old heartbeat: {e}")));
            }
            _ => {}
        }
        let mut command = Command::new(&exe);
        command
            .arg("run")
            .arg("--data")
            .arg(&self.data_dir)
            .env(LAUNCHER_VERSION_VAR, env!("CARGO_PKG_VERSION"))
            .env(PAYLOAD_VERSION_VAR, version)
            .env_remove(PAYLOAD_UPDATES_VAR);
        if let Ok(launcher) = std::env::current_exe() {
            command.env(LAUNCHER_EXE_VAR, launcher);
        }
        if self.payload_updates {
            command.env(PAYLOAD_UPDATES_VAR, "1");
        }
        command
            .spawn()
            .map(Proc)
            .map_err(|e| Error::Process(format!("start {}: {e}", exe.display())))
    }
}

/// The payload touches `<data>/payload.alive` while healthy; no fresh file within
/// `stale_after` means unhealthy, with a start-up grace period.
pub struct AliveFileProbe {
    /// Data directory.
    pub data_dir: PathBuf,
    /// Longest accepted file age.
    pub stale_after: Duration,
    /// A payload up at least this long counts as healthy before it writes the file (older
    /// 1.x payloads never do), so the probe only ever *fails* on a stale file it wrote.
    pub grace_ms: u64,
}

/// Age of the alive file: the fresher of its modification time and the unix ms the payload
/// wrote into it (the file system may not touch the mtime of a rewrite; RT-3075).
fn alive_age(path: &Path) -> Option<Duration> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    let now = SystemTime::now();
    let by_mtime = now.duration_since(m).ok();
    let by_content = fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms))
        .and_then(|at| now.duration_since(at).ok());
    match (by_mtime, by_content) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Probe for AliveFileProbe {
    fn healthy(&mut self, _version: &str, uptime_ms: u64) -> bool {
        // A fresh file never confirms early: a payload that beats and dies within the grace
        // period must still count towards the rollback.
        uptime_ms >= self.grace_ms
            && alive_age(&self.data_dir.join("payload.alive"))
                .is_none_or(|age| age <= self.stale_after)
    }
}

/// Real clock; `wait` is a stop-interruptible sleep.
pub struct SystemEnv {
    start: std::time::Instant,
    /// Stop flag of the service (or of the console run).
    pub stop: StopSignal,
}

impl SystemEnv {
    /// New environment.
    pub fn new(stop: StopSignal) -> SystemEnv {
        SystemEnv {
            start: std::time::Instant::now(),
            stop,
        }
    }
}

impl Env for SystemEnv {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn wait(&mut self, ms: u64) -> bool {
        self.stop.wait_timeout(Duration::from_millis(ms))
    }
}
