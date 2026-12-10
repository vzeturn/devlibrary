//! `dl-agent pda-edge`: runs the PDA Order API and its own PostgreSQL as two Windows services on
//! the store host (RT-2352 slice S4, docs/decisions/0015-lan-first-pda-order-on-site.md).
//!
//! Scope of this slice: preflight, the pinned runtime and Postgres, sealed secrets, backup
//! before migrate with rollback, and `status`. The certificate, its DNS name and the firewall rule
//! are in `cert` (slice S5).
//! Every outside effect sits behind a trait so the tests run on any host; the real
//! implementations (`real`, `services::Scm`) are only exercised on Windows.

use std::fmt;
use std::path::{Path, PathBuf};

use dl_json::Value;

pub mod cert;
pub mod cli;
pub mod install;
pub mod local_dns;
pub mod manifest;
pub mod preflight;
pub mod real;
pub mod secrets;
pub mod services;
pub mod status;
pub mod upgrade;

#[cfg(test)]
mod tests;

/// The API service (`dotnet MM.PdaOrder.Api.dll`).
pub const SERVICE_API: &str = "AzoloPdaEdge";
/// The private PostgreSQL service.
pub const SERVICE_PG: &str = "AzoloPdaEdgePg";
/// Postgres listens here, on localhost only.
pub const PG_PORT: u16 = 5440;
/// The API's loopback HTTP port used for the readiness probe.
pub const API_LOCAL_PORT: u16 = 5051;
/// Database name, migration role and application role.
pub const PG_DATABASE: &str = "pdaorder";
/// The role that owns the schema and migrates.
pub const ROLE_MIG: &str = "pda_mig";
/// The role the running API connects as.
pub const ROLE_APP: &str = "pda_app";
/// How long a new release has to become healthy before it is rolled back.
pub const HEALTH_WINDOW_SECS: u64 = 120;

/// Stable failure codes (printed to the operator, recorded by the hub).
pub mod code {
    /// The LAN resolver answers `<site>.lan.azolo.vn` with this host's LAN IP.
    pub const LOCAL_DNS_OK: &str = "EDGE_LOCAL_DNS_OK";
    /// It does not, so PDAs cannot find the server while the internet is down.
    pub const LOCAL_DNS_MISSING: &str = "EDGE_LOCAL_DNS_MISSING";
    /// `modules.pda_edge` holds a value the DNS probe cannot use.
    pub const CONFIG_INVALID: &str = "EDGE_CONFIG_INVALID";
    /// The on-site certificate could not be requested, installed or served.
    pub const CERT_FAILED: &str = "EDGE_CERT_FAILED";
    /// The installed certificate has under 21 days left.
    pub const CERT_EXPIRING: &str = "EDGE_CERT_EXPIRING";
    /// Something else listens on 443.
    pub const PORT_443_BUSY: &str = "EDGE_PORT_443_BUSY";
    /// Under 4 GB free RAM or 20 GB free disk.
    pub const HOST_TOO_SMALL: &str = "EDGE_HOST_TOO_SMALL";
    /// Windows build below 14393.
    pub const OS_UNSUPPORTED: &str = "EDGE_OS_UNSUPPORTED";
    /// A probe could not run, so nothing is claimed about the host.
    pub const PROBE_FAILED: &str = "EDGE_PREFLIGHT_PROBE_FAILED";
    /// The manifest has no SHA-256 for a pinned file.
    pub const PIN_UNSET: &str = "EDGE_PIN_UNSET";
    /// A file does not match its pinned SHA-256.
    pub const HASH_MISMATCH: &str = "EDGE_HASH_MISMATCH";
    /// artifact.json is missing/unreadable or its hash does not match the files.
    pub const ARTIFACT_INVALID: &str = "EDGE_ARTIFACT_INVALID";
    /// A step of the install failed.
    pub const INSTALL_FAILED: &str = "EDGE_INSTALL_FAILED";
    /// Secrets could not be generated, sealed or opened.
    pub const SECRETS_FAILED: &str = "EDGE_SECRETS_FAILED";
    /// The service control manager refused.
    pub const SERVICE_FAILED: &str = "EDGE_SERVICE_FAILED";
    /// pg_dump failed, so nothing was changed.
    pub const BACKUP_FAILED: &str = "EDGE_BACKUP_FAILED";
    /// The upgrade failed and the previous release was put back.
    pub const UPGRADE_ROLLED_BACK: &str = "EDGE_UPGRADE_ROLLED_BACK";
    /// The rollback itself failed: manual repair needed.
    pub const ROLLBACK_FAILED: &str = "EDGE_ROLLBACK_FAILED";
    /// No previous release or backup to go back to.
    pub const NO_PREVIOUS: &str = "EDGE_NO_PREVIOUS";
    /// pda-edge is not installed here.
    pub const NOT_INSTALLED: &str = "EDGE_NOT_INSTALLED";
}

/// A failure with a stable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeError {
    /// One of [`code`].
    pub code: &'static str,
    /// Human text; never holds a secret.
    pub message: String,
}

impl EdgeError {
    /// A new error.
    pub fn new(code: &'static str, message: impl Into<String>) -> EdgeError {
        EdgeError {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for EdgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for EdgeError {}

/// Where everything lives, under `<data>/pda-edge`.
#[derive(Debug, Clone)]
pub struct Layout {
    /// The module root.
    pub root: PathBuf,
}

impl Layout {
    /// The layout for agent data dir `data`.
    pub fn new(data: &Path) -> Layout {
        Layout {
            root: data.join("pda-edge"),
        }
    }
    /// Private DOTNET_ROOT.
    pub fn dotnet(&self) -> PathBuf {
        self.root.join("dotnet")
    }
    /// The unpacked EDB binaries.
    pub fn pgsql(&self) -> PathBuf {
        self.root.join("pgsql")
    }
    /// The cluster.
    pub fn pgdata(&self) -> PathBuf {
        self.root.join("pgdata")
    }
    /// The active release.
    pub fn app_current(&self) -> PathBuf {
        self.root.join("app").join("current")
    }
    /// The release before it.
    pub fn app_previous(&self) -> PathBuf {
        self.root.join("app").join("previous")
    }
    /// pg_dump files.
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }
    /// Sealed secrets.
    pub fn secrets(&self) -> PathBuf {
        self.root.join("secrets")
    }
    fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }
}

/// Reads `state.json` (`None` before install).
pub fn read_state(layout: &Layout) -> Result<Option<Value>, EdgeError> {
    crate::store::read_json(&layout.state_file())
        .map_err(|e| EdgeError::new(code::INSTALL_FAILED, format!("state.json: {e}")))
}

/// Writes `state.json`.
pub fn write_state(layout: &Layout, v: &Value) -> Result<(), EdgeError> {
    crate::store::write_json(&layout.state_file(), v)
        .map_err(|e| EdgeError::new(code::INSTALL_FAILED, format!("state.json: {e}")))
}

pub(crate) fn io_err(code: &'static str, what: &str, e: impl fmt::Display) -> EdgeError {
    EdgeError::new(code, format!("{what}: {e}"))
}
