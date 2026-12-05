//! Why the run loop ended. Defined beside the run loop (every target); `crate::relaunch`
//! re-exports it for the Windows service restart path.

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
