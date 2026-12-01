//! Planned restarts without the service manager's recovery delay (RT-1750).
//!
//! An installed update, a rollback or the `restart` command ends the run loop with
//! [`Exit::Restart`]. Under the Windows service manager this used to be exit code 75: the SCM
//! logged "terminated unexpectedly", counted a failure and ran the recovery action for that
//! count. The count only resets after a whole day without a failure, so a few updates a day
//! pushed every later restart to the 60-second action, and the PMS link was down that long.
//!
//! Now the service starts a detached helper (`<exe> relaunch --data <dir>`) and stops cleanly
//! with exit code 0, which the SCM neither logs as a failure nor counts. The helper waits for
//! the service to reach Stopped and starts it at once. When the helper cannot be started, or
//! dies at once (a rolled-back binary without the command), the agent falls back to exit
//! code 75 and the recovery actions ([`crate::service_watch::expected_recovery`]: 1 s, 2 s,
//! 30 s). A failed boot ([`Exit::Retry`]) and crashes still go through the recovery
//! actions, so a loop backs off.

use std::path::Path;
use std::time::{Duration, Instant};

use dl_winsvc::scm::State;

use crate::Error;

/// The hidden subcommand the helper runs.
pub const COMMAND: &str = "relaunch";
/// How often the helper looks at the service.
pub const POLL: Duration = Duration::from_millis(200);
/// How long the helper waits for the old process to stop and the new one to start.
pub const GIVE_UP: Duration = Duration::from_secs(120);
/// How long the service watches a new helper before trusting it to restart the service.
pub const HELPER_CHECK: Duration = Duration::from_millis(500);

/// Why the run loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// Asked to stop (service stop, Ctrl-C).
    Stopped,
    /// Planned restart: an update was installed or rolled back, or a `restart` command came.
    Restart,
    /// Restart after a failure (the boot failed): left to the service manager's recovery
    /// actions, which back off.
    Retry,
    /// The hub revoked this agent; the identity is wiped.
    Revoked,
}

impl Exit {
    /// Process / service exit code: 75 makes the service manager restart the agent.
    pub fn code(self) -> u32 {
        match self {
            Exit::Restart | Exit::Retry => crate::update::RESTART_EXIT_CODE as u32,
            Exit::Stopped | Exit::Revoked => 0,
        }
    }
}

/// The service exit code for the run loop's `code`: a planned restart (75) of a service
/// becomes a clean stop (0) once `spawn_helper` has a helper running that starts the
/// service again; anything else, or a helper that fails, keeps `code`.
pub fn service_exit_code(
    code: i32,
    planned: bool,
    spawn_helper: impl FnOnce() -> Result<(), Error>,
) -> i32 {
    if !planned || code != crate::update::RESTART_EXIT_CODE {
        return code;
    }
    match spawn_helper() {
        Ok(()) => {
            dl_log::info!("restart helper started; stopping cleanly");
            0
        }
        Err(e) => {
            dl_log::warn!("restart helper failed, leaving the restart to the service manager"; error = %e);
            code
        }
    }
}

/// What the helper does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The old process has not stopped yet.
    Wait,
    /// The service is stopped: start it.
    Start,
    /// The service runs again (started by someone else): nothing to do.
    Done,
}

/// The helper's next step for the service in `state`; `seen_stop` is whether it has seen the
/// service stopping or stopped since it began (before that, Running is the old process).
pub fn step(state: State, seen_stop: bool) -> Step {
    match state {
        State::Stopped => Step::Start,
        State::StopPending => Step::Wait,
        _ if seen_stop => Step::Done,
        _ => Step::Wait,
    }
}

/// Starts the helper: `exe relaunch --data dir`, detached so it outlives this process.
/// `Err` when it cannot start or exits within [`HELPER_CHECK`].
pub fn spawn_helper(exe: &Path, dir: &Path) -> Result<(), Error> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(COMMAND)
        .arg("--data")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Config(format!("start {}: {e}", exe.display())))?;
    std::thread::sleep(HELPER_CHECK);
    match child.try_wait() {
        Ok(None) => Ok(()),
        Ok(Some(status)) => Err(Error::Config(format!(
            "the helper exited at once ({status})"
        ))),
        Err(e) => Err(Error::Config(format!("cannot watch the helper: {e}"))),
    }
}

/// The helper: waits for `service` to stop, then starts it. Returns the process exit code.
pub fn run(service: &str) -> i32 {
    if !cfg!(windows) {
        dl_log::error!("relaunch runs under the Windows service manager only");
        return crate::cli::EXIT_CONFIG;
    }
    match relaunch(service) {
        Ok(()) => 0,
        Err(e) => {
            // The watchdog task starts a stopped service within minutes.
            dl_log::error!("relaunch failed"; service = service, error = %e);
            1
        }
    }
}

fn relaunch(service: &str) -> Result<(), Error> {
    let manager = dl_winsvc::scm::Manager::connect().map_err(crate::cli::svc)?;
    let svc = manager.open(service).map_err(crate::cli::svc)?;
    let started = Instant::now();
    let mut seen_stop = false;
    let mut last_error = None;
    while started.elapsed() < GIVE_UP {
        let state = svc.status().map_err(crate::cli::svc)?.state;
        seen_stop |= matches!(state, State::Stopped | State::StopPending);
        match step(state, seen_stop) {
            Step::Done => return Ok(()),
            Step::Wait => {}
            Step::Start => match svc.start(&[]) {
                Ok(()) => {
                    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    dl_log::info!("service started again"; service = service, ms = ms);
                    return Ok(());
                }
                Err(e) if e.code() == Some(dl_winsvc::codes::SERVICE_ALREADY_RUNNING) => {
                    return Ok(());
                }
                Err(e) => last_error = Some(e.to_string()),
            },
        }
        std::thread::sleep(POLL);
    }
    Err(Error::Config(format!(
        "service did not restart within {} s{}",
        GIVE_UP.as_secs(),
        last_error.map(|e| format!(": {e}")).unwrap_or_default()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_waits_for_the_old_process_then_starts_the_service() {
        assert_eq!(
            step(State::Running, false),
            Step::Wait,
            "still the old process"
        );
        assert_eq!(step(State::StopPending, true), Step::Wait);
        assert_eq!(step(State::Stopped, true), Step::Start);
        assert_eq!(
            step(State::Stopped, false),
            Step::Start,
            "stopped before the first look"
        );
        assert_eq!(
            step(State::StartPending, true),
            Step::Done,
            "someone else started it"
        );
        assert_eq!(step(State::Running, true), Step::Done);
    }

    #[test]
    fn a_planned_restart_stops_cleanly_once_the_helper_runs() {
        let restart = crate::update::RESTART_EXIT_CODE;
        assert_eq!(service_exit_code(restart, true, || Ok(())), 0);
        let failed = || Err(Error::Config("no such command".into()));
        assert_eq!(
            service_exit_code(restart, true, failed),
            restart,
            "fallback: SCM recovery"
        );
    }

    #[test]
    fn other_exits_never_start_a_helper() {
        let restart = crate::update::RESTART_EXIT_CODE;
        let never = || -> Result<(), Error> { panic!("no helper for this exit") };
        assert_eq!(
            service_exit_code(restart, false, never),
            restart,
            "a failed boot backs off"
        );
        assert_eq!(service_exit_code(0, true, never), 0);
        assert_eq!(service_exit_code(78, true, never), 78);
    }

    #[test]
    fn exit_codes() {
        assert_eq!(Exit::Restart.code(), 75);
        assert_eq!(Exit::Retry.code(), 75);
        assert_eq!(Exit::Stopped.code(), 0);
        assert_eq!(Exit::Revoked.code(), 0);
    }
}
