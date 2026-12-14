//! What a start of the launcher exe is for. After the migration release the launcher sits at
//! the 1.x exe path, which the 1.x service, its watchdog task and its restart helper all
//! start with their own verbs; only the service verb may supervise a payload.

/// The kind of start, decided by the first argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invocation {
    /// The service (`run --data <dir>`) or a bare start: supervise the payload.
    Supervise,
    /// The 1.x restart helper (`relaunch`): start the service once it has stopped.
    Relaunch,
    /// Any other verb (`watchdog`, `status`, `--version`, ...): the payload answers it.
    Payload,
}

/// Classifies the arguments after the exe name.
pub fn classify(args: &[String]) -> Invocation {
    match args.first().map(String::as_str) {
        None | Some("run" | "--data") => Invocation::Supervise,
        Some("relaunch") => Invocation::Relaunch,
        Some(_) => Invocation::Payload,
    }
}
