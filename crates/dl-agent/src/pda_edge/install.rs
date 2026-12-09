//! `install`: preflight, pinned files, sealed secrets, cluster, services.

use std::fs;
use std::path::{Path, PathBuf};

use dl_json::json;

use super::manifest::{Manifest, verify_artifact, verify_pin};
use super::preflight::{self, HostProbe, OsProbe, PortProbe};
use super::secrets::{self, Sealer, Secret};
use super::services::{Services, SvcState, api_binary_path, pg_binary_path, pg_conf};
use super::upgrade::{Database, copy_dir};
use super::{
    EdgeError, Layout, PG_PORT, SERVICE_API, SERVICE_PG, code, io_err, read_state, write_state,
};

/// Unpacking and the Postgres tools (real ones run the EDB binaries).
pub trait Tools {
    /// Extracts a zip into `dest`.
    fn extract(&self, zip: &Path, dest: &Path) -> Result<(), EdgeError>;
    /// `initdb` with `mig` as the superuser (password through a file, never argv).
    fn initdb(&self, l: &Layout, mig: &Secret) -> Result<(), EdgeError>;
    /// With the cluster running: creates the database and the application role.
    fn provision(&self, l: &Layout, mig: &Secret, app: &Secret) -> Result<(), EdgeError>;
}

/// Files the operator hands over.
pub struct Inputs {
    /// ASP.NET Core runtime zip.
    pub runtime_zip: PathBuf,
    /// PostgreSQL binaries zip.
    pub postgres_zip: PathBuf,
    /// Unpacked release folder (with artifact.json).
    pub artifact: PathBuf,
    /// Pins.
    pub manifest: Manifest,
}

/// What install needs.
pub struct Env<'a> {
    /// Folder layout.
    pub layout: &'a Layout,
    /// Where preflight measures disk.
    pub data: &'a Path,
    /// Service control.
    pub svc: &'a dyn Services,
    /// Secret sealing.
    pub sealer: &'a dyn Sealer,
    /// Unpack and Postgres tools.
    pub tools: &'a dyn Tools,
    /// Database tools (for the first migration).
    pub db: &'a dyn Database,
    /// Port probe.
    pub port: &'a dyn PortProbe,
    /// RAM and disk probe.
    pub host: &'a dyn HostProbe,
    /// OS probe.
    pub os: &'a dyn OsProbe,
}

/// Installs. All preflight failures are reported together (first one is the error, the rest
/// are in its message). Nothing is written before every check passed.
pub fn install(env: &Env<'_>, inp: &Inputs) -> Result<(), EdgeError> {
    let l = env.layout;
    if read_state(l)?.is_some() {
        return Err(EdgeError::new(
            code::INSTALL_FAILED,
            "already installed; use upgrade",
        ));
    }
    let fails = preflight::run(env.port, env.host, env.os, env.data);
    if let Some(first) = fails.first() {
        let all: Vec<String> = fails.iter().map(|e| e.to_string()).collect();
        return Err(EdgeError::new(first.code, all.join("; ")));
    }
    verify_pin(&inp.manifest.runtime, &inp.runtime_zip)?;
    verify_pin(&inp.manifest.postgres, &inp.postgres_zip)?;
    let hash = verify_artifact(&inp.artifact)?;

    fs::create_dir_all(&l.root).map_err(|e| io_err(code::INSTALL_FAILED, "create root", e))?;
    env.tools.extract(&inp.runtime_zip, &l.dotnet())?;
    env.tools.extract(&inp.postgres_zip, &l.root)?;
    copy_dir(&inp.artifact, &l.app_current())?;

    let sec = secrets::generate()?;
    secrets::save(l, env.sealer, &sec)?;
    env.tools.initdb(l, &sec.mig)?;
    append_conf(l)?;

    env.svc
        .create(SERVICE_PG, "Azolo PDA Edge database", &pg_binary_path(l))?;
    env.svc
        .create(SERVICE_API, "Azolo PDA Edge", &api_binary_path(l))?;
    env.svc.start(SERVICE_PG)?;
    env.tools.provision(l, &sec.mig, &sec.app)?;
    env.db.migrate(&l.app_current())?;

    write_state(
        l,
        &json!({
            "artifactSha256": hash,
            "runtime": inp.manifest.runtime.summary(),
            "postgres": inp.manifest.postgres.summary(),
            "pgPort": PG_PORT,
        }),
    )
}

fn append_conf(l: &Layout) -> Result<(), EdgeError> {
    let f = l.pgdata().join("postgresql.conf");
    let mut text =
        fs::read_to_string(&f).map_err(|e| io_err(code::INSTALL_FAILED, "postgresql.conf", e))?;
    text.push_str(&pg_conf());
    fs::write(&f, text).map_err(|e| io_err(code::INSTALL_FAILED, "postgresql.conf", e))
}

/// True when both services are registered (used by status and CLI guards).
pub fn registered(svc: &dyn Services) -> Result<bool, EdgeError> {
    Ok(svc.state(SERVICE_API)? != SvcState::Missing && svc.state(SERVICE_PG)? != SvcState::Missing)
}
