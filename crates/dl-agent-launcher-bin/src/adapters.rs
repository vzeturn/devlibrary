//! Std adapters for the supervisor ports: real processes, a heartbeat-file probe, real time.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child as OsChild, Command};
use std::time::{Duration, SystemTime};

use dl_agent_launcher::Error;
use dl_agent_launcher::supervisor::{Child, Env, Probe, Runner};
use dl_winsvc::StopSignal;

/// Payload processes: `<store>/versions/<v>/payload.bin run --data <data>`.
pub struct ProcessRunner {
    /// Path of a version's payload binary.
    pub payload_path: Box<dyn Fn(&str) -> PathBuf>,
    /// Data directory shared with the payload.
    pub data_dir: PathBuf,
    /// Version of the last spawn.
    pub last: Option<String>,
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
        // A heartbeat left by another version must not vouch for this one.
        if self.last.as_deref().is_some_and(|l| l != version) {
            match fs::remove_file(self.data_dir.join("payload.alive")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Error::Process(format!("remove payload.alive: {e}")));
                }
                _ => {}
            }
        }
        self.last = Some(version.to_string());
        let exe = (self.payload_path)(version);
        Command::new(&exe)
            .arg("run")
            .arg("--data")
            .arg(&self.data_dir)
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

fn alive_age(path: &Path) -> Option<Duration> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(m).ok()
}

impl Probe for AliveFileProbe {
    fn healthy(&mut self, _version: &str, uptime_ms: u64) -> bool {
        match alive_age(&self.data_dir.join("payload.alive")) {
            Some(age) => age <= self.stale_after,
            None => uptime_ms >= self.grace_ms,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_of_another_version_is_removed_before_spawn() {
        let dir = std::env::temp_dir().join(format!("dl-launcher-alive-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let alive = dir.join("payload.alive");
        let mut r = ProcessRunner {
            payload_path: Box::new(|_| PathBuf::from("/nonexistent/payload.bin")),
            data_dir: dir.clone(),
            last: None,
        };
        fs::write(&alive, "").unwrap();
        assert!(r.spawn("1.0.0").is_err());
        assert!(alive.exists(), "a restart of the same install keeps it");
        assert!(r.spawn("2.0.0").is_err());
        assert!(!alive.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
