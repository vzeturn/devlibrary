//! Launcher self-update: design + guarded stub (phase 2; ADR 0016 decision 4).
//!
//! The launcher is the service binary, so replacing it is the one step that can strand a
//! machine. The planned mechanism is the 1.x one: stage `launcher.new`, rename-swap on exit,
//! keep `launcher.prev`. Until that is built and canaried, [`plan`] only answers *whether*
//! an update would be allowed, and [`apply`] always refuses, so nothing can enable it by
//! accident.

use crate::Error;
use crate::manifest::{Kind, PackageManifest, parse_version};

/// What a launcher update would be allowed to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Allowed in principle; carries the target version.
    Eligible(String),
    /// Not now, with the reason.
    Skip(String),
}

/// The guards: launcher kind, strictly newer, only a `required` release, and never in the
/// same step as a payload update (so a failure has one cause).
pub fn plan(
    running: &str,
    m: &PackageManifest,
    required: bool,
    payload_update_in_flight: bool,
) -> Result<Plan, Error> {
    if m.kind != Kind::Launcher {
        return Err(Error::Manifest(format!("not a launcher manifest: {}", m.kind.as_str())));
    }
    if parse_version(&m.version)? <= parse_version(running)? {
        return Ok(Plan::Skip(format!("{} is not newer than {running}", m.version)));
    }
    if !required {
        return Ok(Plan::Skip("launcher updates only on required releases".into()));
    }
    if payload_update_in_flight {
        return Ok(Plan::Skip("a payload update is in flight".into()));
    }
    Ok(Plan::Eligible(m.version.clone()))
}

/// Not implemented on purpose: see the module doc.
pub fn apply(_m: &PackageManifest) -> Result<(), Error> {
    Err(Error::Store("launcher self-update is not enabled in this build".into()))
}
