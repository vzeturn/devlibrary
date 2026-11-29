//! The runner's side of Change Tracking (RT-1318 S10, ADR 0011 D2): what a capture
//! session needs to run the [`CtReader`] beside its scheduler, and the real
//! [`CtFallback`].

use std::sync::Arc;

use super::ct_reader::{CtFallback, CtFallbackReason, CtPort};
use super::ct_sql::SqlCtPort;
use super::error::{CaptureError, Result};
use super::modes::CaptureModeSettings;
use super::sinks_bridge::BatchStore;
use super::sql_server_source::SqlServerSourceOptions;
use crate::config::CaptureFlags;
use crate::util::ctx::Ctx;

/// Builds the Change Tracking port of a session (production: [`SqlCtPort`] on its own
/// connection as `pda_sync`).
pub type CtPortFactory = Arc<dyn Fn() -> Result<Arc<dyn CtPort>> + Send + Sync>;

/// The SQL Server options of a session's connection (per session, so a re-enroll's new
/// password is picked up).
pub type SqlOptionsFactory = Arc<dyn Fn() -> Result<SqlServerSourceOptions> + Send + Sync>;

/// What the runner reads Change Tracking with; absent, every table is polled.
#[derive(Clone)]
pub struct ChangeTrackingDependencies {
    /// The modes' settings (flag, allow list, retry).
    pub settings: CaptureModeSettings,
    /// The port factory, run once per session.
    pub port: CtPortFactory,
}

impl std::fmt::Debug for ChangeTrackingDependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeTrackingDependencies")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl ChangeTrackingDependencies {
    /// Change Tracking over SQL Server per `flags`; `None` while
    /// `capture.change_tracking` is off, so nothing about it is even built.
    pub fn over_sql(flags: &CaptureFlags, options: SqlOptionsFactory) -> Option<Self> {
        if !flags.change_tracking {
            return None;
        }
        let port: CtPortFactory =
            Arc::new(move || Ok(Arc::new(SqlCtPort::new(options()?)) as Arc<dyn CtPort>));
        Some(ChangeTrackingDependencies {
            settings: CaptureModeSettings::from_flags(flags),
            port,
        })
    }
}

/// [`CtFallback`] as the existing targeted stream resnapshot (ADR 0102): the request is
/// stored in the outbox (one immediate transaction) before `resync` returns, the running
/// session restarts on it, forgets the table's shadow and its initial load sends the whole
/// table again.
pub struct StreamResync {
    store: Arc<dyn BatchStore>,
}

impl std::fmt::Debug for StreamResync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamResync").finish_non_exhaustive()
    }
}

impl StreamResync {
    /// A fallback over `store`.
    pub fn new(store: Arc<dyn BatchStore>) -> StreamResync {
        StreamResync { store }
    }

    /// The reason stored with the request.
    pub fn reason(reason: CtFallbackReason) -> String {
        match reason {
            CtFallbackReason::NoVersion => "change tracking: no version yet".to_owned(),
            CtFallbackReason::VersionTooOld { stored, min_valid } => format!(
                "change tracking: version {stored} is older than the oldest kept ({min_valid})"
            ),
        }
    }
}

impl CtFallback for StreamResync {
    fn resync(&self, table: &str, reason: CtFallbackReason, ctx: &Ctx) -> Result<()> {
        if ctx.is_done() {
            return Err(CaptureError::cancelled());
        }
        self.store
            .request_stream_resnapshot(&[table.to_owned()], &Self::reason(reason))
    }
}
