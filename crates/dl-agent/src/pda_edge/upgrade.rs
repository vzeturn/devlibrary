//! Upgrade and rollback: back up first, swap the release, migrate, wait for health, and put
//! the previous release and the dump back when the new one does not become healthy.

use std::fs;
use std::path::Path;

use dl_json::{Value, json};

use super::manifest::verify_artifact;
use super::services::Services;
use super::{
    EdgeError, HEALTH_WINDOW_SECS, Layout, SERVICE_API, code, io_err, read_state, write_state,
};

/// The database side of an upgrade.
pub trait Database {
    /// `pg_dump -Fc` of the application database into `file`.
    fn dump(&self, file: &Path) -> Result<(), EdgeError>;
    /// Puts the dump back (clean restore).
    fn restore(&self, file: &Path) -> Result<(), EdgeError>;
    /// Runs the release's migrations (`--migrate-only`).
    fn migrate(&self, release: &Path) -> Result<(), EdgeError>;
}

/// The API's readiness.
pub trait Health {
    /// True when `/health/ready` answers 200 within `secs`.
    fn wait_ready(&self, secs: u64) -> bool;
}

/// Everything an upgrade touches.
pub struct Env<'a> {
    /// Folder layout.
    pub layout: &'a Layout,
    /// Service control.
    pub svc: &'a dyn Services,
    /// Database tools.
    pub db: &'a dyn Database,
    /// Readiness probe.
    pub health: &'a dyn Health,
}

/// Recursive copy.
pub(crate) fn copy_dir(src: &Path, dst: &Path) -> Result<(), EdgeError> {
    let bad = |e: std::io::Error| io_err(code::INSTALL_FAILED, &dst.display().to_string(), e);
    fs::create_dir_all(dst).map_err(bad)?;
    for e in fs::read_dir(src).map_err(bad)? {
        let e = e.map_err(bad)?;
        let to = dst.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            fs::copy(e.path(), &to).map_err(bad)?;
        }
    }
    Ok(())
}

fn remove(p: &Path) -> Result<(), EdgeError> {
    if p.exists() {
        fs::remove_dir_all(p)
            .map_err(|e| io_err(code::INSTALL_FAILED, &p.display().to_string(), e))?;
    }
    Ok(())
}

fn state_str(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn opt(s: Option<String>) -> Value {
    s.map(Value::from).unwrap_or(Value::Null)
}

/// Stops the API, puts `previous` back as `current`, restores `backup`, starts and checks.
fn restore_previous(env: &Env<'_>, backup: &Path) -> Result<(), EdgeError> {
    let l = env.layout;
    env.svc.stop(SERVICE_API)?;
    if l.app_previous().exists() {
        remove(&l.app_current())?;
        fs::rename(l.app_previous(), l.app_current())
            .map_err(|e| io_err(code::ROLLBACK_FAILED, "restore previous release", e))?;
    }
    env.db.restore(backup)?;
    env.svc.start(SERVICE_API)?;
    if !env.health.wait_ready(HEALTH_WINDOW_SECS) {
        return Err(EdgeError::new(
            code::ROLLBACK_FAILED,
            "the previous release did not become healthy",
        ));
    }
    Ok(())
}

fn as_rollback_failed(e: EdgeError) -> EdgeError {
    if e.code == code::ROLLBACK_FAILED {
        e
    } else {
        EdgeError::new(code::ROLLBACK_FAILED, e.message)
    }
}

/// Upgrades to the release in `artifact`. Returns its hash. A failure after the backup rolls
/// back and answers `EDGE_UPGRADE_ROLLED_BACK`; a failing rollback answers `EDGE_ROLLBACK_FAILED`.
pub fn upgrade(env: &Env<'_>, artifact: &Path) -> Result<String, EdgeError> {
    let l = env.layout;
    let hash = verify_artifact(artifact)?;
    let state = read_state(l)?
        .ok_or_else(|| EdgeError::new(code::NOT_INSTALLED, "pda-edge is not installed"))?;
    let old_hash = state_str(&state, "artifactSha256");
    fs::create_dir_all(l.backups()).map_err(|e| io_err(code::BACKUP_FAILED, "backups dir", e))?;
    let backup = l
        .backups()
        .join(format!("pre-{}.dump", &hash[..12.min(hash.len())]));
    env.db.dump(&backup).map_err(|e| {
        EdgeError::new(
            code::BACKUP_FAILED,
            format!("nothing was changed: {}", e.message),
        )
    })?;

    let attempt = (|| -> Result<(), EdgeError> {
        env.svc.stop(SERVICE_API)?;
        remove(&l.app_previous())?;
        if l.app_current().exists() {
            fs::rename(l.app_current(), l.app_previous())
                .map_err(|e| io_err(code::INSTALL_FAILED, "keep previous release", e))?;
        }
        copy_dir(artifact, &l.app_current())?;
        env.db.migrate(&l.app_current())?;
        env.svc.start(SERVICE_API)?;
        if env.health.wait_ready(HEALTH_WINDOW_SECS) {
            Ok(())
        } else {
            Err(EdgeError::new(
                code::UPGRADE_ROLLED_BACK,
                format!("not healthy within {HEALTH_WINDOW_SECS} s"),
            ))
        }
    })();
    if let Err(why) = attempt {
        restore_previous(env, &backup).map_err(as_rollback_failed)?;
        return Err(EdgeError::new(
            code::UPGRADE_ROLLED_BACK,
            format!("previous release and data put back: {}", why.message),
        ));
    }
    let mut s = state;
    set_key(&mut s, "artifactSha256", json!(hash.clone()));
    set_key(&mut s, "previousArtifactSha256", opt(old_hash));
    set_key(&mut s, "lastBackup", json!(backup.display().to_string()));
    write_state(l, &s)?;
    Ok(hash)
}

/// Goes back to the previous release and the last backup.
pub fn rollback(env: &Env<'_>) -> Result<(), EdgeError> {
    let l = env.layout;
    let state = read_state(l)?
        .ok_or_else(|| EdgeError::new(code::NOT_INSTALLED, "pda-edge is not installed"))?;
    let backup = state_str(&state, "lastBackup")
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists() && l.app_previous().exists())
        .ok_or_else(|| EdgeError::new(code::NO_PREVIOUS, "no previous release or backup"))?;
    restore_previous(env, &backup)?;
    let mut s = state;
    let prev = state_str(&s, "previousArtifactSha256");
    set_key(&mut s, "artifactSha256", opt(prev));
    set_key(&mut s, "previousArtifactSha256", Value::Null);
    set_key(&mut s, "lastBackup", Value::Null);
    write_state(l, &s)
}

fn set_key(v: &mut Value, key: &str, val: Value) {
    if let Value::Object(m) = v {
        m.insert(key, val);
    }
}
