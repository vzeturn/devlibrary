//! The two Windows services, behind a trait so the tests need no service manager.

use std::path::Path;
use std::time::Duration;

use super::{EdgeError, Layout, PG_PORT, SERVICE_PG, code};

/// What a service is doing, as far as the edge cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcState {
    /// Not registered.
    Missing,
    /// Registered and stopped.
    Stopped,
    /// Running.
    Running,
    /// Starting, stopping or paused.
    Other,
}

impl SvcState {
    /// The word printed by `status`.
    pub fn word(self) -> &'static str {
        match self {
            SvcState::Missing => "missing",
            SvcState::Stopped => "stopped",
            SvcState::Running => "running",
            SvcState::Other => "transition",
        }
    }
}

/// Service control used by install, upgrade and status.
pub trait Services {
    /// State of `name`.
    fn state(&self, name: &str) -> Result<SvcState, EdgeError>;
    /// Registers an automatic-start service with restart recovery.
    fn create(&self, name: &str, display: &str, binary: &str) -> Result<(), EdgeError>;
    /// Starts it and waits until it runs.
    fn start(&self, name: &str) -> Result<(), EdgeError>;
    /// Stops it and waits until it has stopped (no-op when already stopped).
    fn stop(&self, name: &str) -> Result<(), EdgeError>;
}

/// [`Services`] over the Windows service control manager (dl-winsvc).
#[derive(Debug, Default)]
pub struct Scm;

fn fail(what: &str, e: impl std::fmt::Display) -> EdgeError {
    EdgeError::new(code::SERVICE_FAILED, format!("{what}: {e}"))
}

impl Services for Scm {
    fn state(&self, name: &str) -> Result<SvcState, EdgeError> {
        let m = dl_winsvc::scm::Manager::connect_read_only().map_err(|e| fail("connect", e))?;
        let s = match m.open_read_only(name) {
            Ok(s) => s,
            Err(e) if e.code() == Some(dl_winsvc::codes::SERVICE_DOES_NOT_EXIST) => {
                return Ok(SvcState::Missing);
            }
            Err(e) => return Err(fail(name, e)),
        };
        Ok(match s.status().map_err(|e| fail(name, e))?.state {
            dl_winsvc::scm::State::Running => SvcState::Running,
            dl_winsvc::scm::State::Stopped => SvcState::Stopped,
            _ => SvcState::Other,
        })
    }

    fn create(&self, name: &str, display: &str, binary: &str) -> Result<(), EdgeError> {
        let m = dl_winsvc::scm::Manager::connect().map_err(|e| fail("connect", e))?;
        let cfg = dl_winsvc::scm::ServiceConfig::new(
            display,
            dl_winsvc::scm::StartType::Automatic,
            binary,
        )
        .with_description("Azolo PDA Order on-site edge");
        let s = m.create(name, &cfg).map_err(|e| fail(name, e))?;
        crate::service_watch::set_recovery(&s).map_err(|e| fail(name, e))
    }

    fn start(&self, name: &str) -> Result<(), EdgeError> {
        let m = dl_winsvc::scm::Manager::connect().map_err(|e| fail("connect", e))?;
        let s = m.open(name).map_err(|e| fail(name, e))?;
        s.start(&[]).map_err(|e| fail(name, e))?;
        s.wait_for_state(dl_winsvc::scm::State::Running, Duration::from_secs(60))
            .map_err(|e| fail(name, e))
    }

    fn stop(&self, name: &str) -> Result<(), EdgeError> {
        let m = dl_winsvc::scm::Manager::connect().map_err(|e| fail("connect", e))?;
        let s = m.open(name).map_err(|e| fail(name, e))?;
        if s.status().map_err(|e| fail(name, e))?.state == dl_winsvc::scm::State::Stopped {
            return Ok(());
        }
        s.stop_and_wait(Duration::from_secs(60))
            .map_err(|e| fail(name, e))
    }
}

fn q(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

/// The API service command line: the private runtime runs the release's dll.
pub fn api_binary_path(l: &Layout) -> String {
    format!(
        "{} {}",
        q(&l.dotnet().join("dotnet.exe")),
        q(&l.app_current().join("MM.PdaOrder.Api.dll"))
    )
}

/// The Postgres service command line (`pg_ctl runservice`).
pub fn pg_binary_path(l: &Layout) -> String {
    format!(
        "{} runservice -N {SERVICE_PG} -D {} -w",
        q(&l.pgsql().join("bin").join("pg_ctl.exe")),
        q(&l.pgdata())
    )
}

/// Lines appended to postgresql.conf: loopback only, own port.
pub fn pg_conf() -> String {
    format!("\n# pda-edge\nlisten_addresses = 'localhost'\nport = {PG_PORT}\n")
}
