//! Port of `MM.Arrival.Sync.Contracts`: the wire contract shared with the Check-In cloud.
//! Everything here must produce the same bytes as the .NET code; `tests/golden_*.rs` hold
//! it to fixtures the .NET code wrote.

pub mod catalog;
pub mod delta;
pub mod envelope;
pub mod hasher;
pub mod key_vault;
pub mod messages;
pub mod projection;
pub mod row;
pub mod validator;
pub mod values;
pub mod vault_ops;
pub mod xml;

pub use catalog::{Catalog, Operation, OperationKind, ParamType, Parameter, catalog};
pub use envelope::{Direction, EnvelopeCipher, ReplayGuard, SyncEnvelope};
pub use messages::{
    AgentHello, AgentPollRequest, AgentPollResponse, AgentProblem, Params, PmsChangeNotice,
    PmsRequest, PmsResponse, PmsResultSet, Status,
};
pub use row::PmsRow;

/// `PmsErrors`: only the SQL error number crosses the wire (messages can carry PMS data).
pub mod errors {
    /// Lock request time out period exceeded.
    pub const LOCK_TIMEOUT: i32 = 1222;
    /// Client-side command timeout.
    pub const COMMAND_TIMEOUT: i32 = -2;
    /// `PmsErrors.ExpiredMessage`: the agent skipped a request whose deadline passed before it
    /// started (the caller already gave up).
    pub const EXPIRED_MESSAGE: &str = "Request expired before the agent started it.";

    /// `PmsErrors.Describe`.
    pub fn describe(n: i32) -> String {
        match n {
            LOCK_TIMEOUT => {
                format!("PMS error {LOCK_TIMEOUT}: record locked by another PMS session")
            }
            COMMAND_TIMEOUT => format!("PMS error {COMMAND_TIMEOUT}: PMS did not answer in time"),
            _ => format!("PMS error {n}"),
        }
    }

    /// The number `RAISERROR` without an id gives: a `srCI_` procedure refusing the call.
    pub const RAISERROR: i32 = 50000;

    /// [`describe`] plus, for a `RAISERROR` (50000) from a named procedure, `[proc#state]`
    /// (RT-2141). Only the procedure name (identifier characters, at most 128) and the state
    /// cross the wire, never the message text; other numbers are unchanged.
    pub fn describe_sql(n: i32, proc: &str, state: u8) -> String {
        let base = describe(n);
        let clean: String = proc
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
            .take(128)
            .collect();
        if n == RAISERROR && !clean.is_empty() {
            format!("{base} [{clean}#{state}]")
        } else {
            base
        }
    }

    /// `PmsErrors.IsRecordLocked`.
    pub fn is_record_locked(error: Option<&str>) -> bool {
        error.is_some_and(|e| e.starts_with(&format!("PMS error {LOCK_TIMEOUT}")))
    }
}
