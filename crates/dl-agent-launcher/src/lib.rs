//! dl-agent 2.0 launcher core (RT-3075, ADR 0016).
//!
//! The launcher is the Windows service binary: installed once, it never reconfigures the
//! service manager again. Updates are signed payload packages downloaded into a versioned
//! store; the launcher flips a "current" pointer atomically, health-checks the new payload
//! and rolls back on failure. This crate holds that logic behind small ports (`Hub`,
//! `Store`, `Health`) so it is tested with fakes; it has no dependency on the service
//! manager at all, which is what makes "an update never touches the SCM" a type-level fact.

pub mod boot;
pub mod bootstrap;
pub mod config;
pub mod identity;
pub mod invocation;
pub mod maintenance;
pub mod manifest;
pub mod mark;
pub mod selfupdate;
pub mod servicelog;
pub mod store;
pub mod supervisor;
pub mod update;

use core::fmt;

/// The product every launcher release line carries.
pub const PRODUCT: &str = "dl-agent";

/// Everything that can go wrong while updating.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Manifest is malformed.
    Manifest(String),
    /// Signature missing, wrong, or from an unknown key.
    Signature(String),
    /// Downloaded bytes do not match the signed size or sha256.
    Hash(String),
    /// Manifest is older than, or equal to, what is installed or last accepted.
    Stale(String),
    /// Store (file system) failure.
    Store(String),
    /// Hub (network) failure.
    Hub(String),
    /// New payload failed its health check; the previous one is current again.
    Unhealthy(String),
    /// No usable 1.x enrollment identity in the data directory (the launcher never enrolls).
    Identity(String),
    /// The payload process could not be started or controlled.
    Process(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (k, m) = match self {
            Error::Manifest(m) => ("manifest", m),
            Error::Signature(m) => ("signature", m),
            Error::Hash(m) => ("hash", m),
            Error::Stale(m) => ("stale", m),
            Error::Store(m) => ("store", m),
            Error::Hub(m) => ("hub", m),
            Error::Unhealthy(m) => ("unhealthy", m),
            Error::Identity(m) => ("identity", m),
            Error::Process(m) => ("process", m),
        };
        write!(f, "{k}: {m}")
    }
}

impl std::error::Error for Error {}
