//! The verified backup before a legacy commit (RT-1930, rule G5) and the marker files of the
//! agent's own auto migration ([`super::auto`]).
//!
//! The export only SELECTs from the old store and the old IIS site is only put in maintenance,
//! so the source is never written. Before the committing upload the agent still keeps a copy
//! it has verified by hash: the bundle zip (what the cloud receives) and, when the store is the
//! `pda.db` file, a byte copy of it. No verified copy: the run is refused, nothing is committed
//! and the site goes back online. A backup holds customer data, so it stays on the customer's
//! machine under `<data dir>/legacy-backup/<run id>`; the report carries counts and names only.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use dl_hash::{Digest, Sha256};
use dl_json::Map;

use super::events::RunEvents;
use super::images::ImageInventory;
use super::sources::LegacySqlSource;
use super::upload::BundleZip;
use crate::contracts::wire::site_event_levels;

use super::sources::{ExportError, Result, stages};
use crate::config::codes;

/// Backup folders kept per machine; older ones are deleted after a new one is verified.
pub const KEEP_BACKUPS: usize = 3;

/// `<data dir>/legacy-backup`, beside the work folder (which is emptied of stale runs).
pub fn backup_root(work_dir: &Path) -> PathBuf {
    work_dir.parent().unwrap_or(work_dir).join("legacy-backup")
}

/// What a verified backup holds: counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReceipt {
    /// The folder of this backup.
    pub dir: PathBuf,
    /// Files in it.
    pub files: u32,
    /// Their total size.
    pub bytes: u64,
}

fn failed(what: &str) -> ExportError {
    ExportError::refused(
        stages::ZIP,
        codes::LEGACY_BACKUP_FAILED,
        format!("no verified backup: {what}"),
    )
}

/// Lowercase hex SHA-256 of a file, read in blocks.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::default();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(dl_encoding::hex::encode(h.finalize()))
}

fn copy_verified(from: &Path, to: &Path) -> Result<u64> {
    let want = sha256_file(from)
        .map_err(|e| failed(&format!("the source could not be read ({:?})", e.kind())))?;
    let bytes = std::fs::copy(from, to)
        .map_err(|e| failed(&format!("the copy could not be written ({:?})", e.kind())))?;
    let got = sha256_file(to)
        .map_err(|e| failed(&format!("the copy could not be read back ({:?})", e.kind())))?;
    if got != want {
        return Err(failed("the copy differs from the source (hash mismatch)"));
    }
    Ok(bytes)
}

/// Copies the zip (and `pda.db` when given) into `<root>/<run id>` and verifies each copy by hash.
/// `zip_sha256` is the hash the upload names: the zip must still match it.
pub fn take_verified(
    root: &Path,
    run_id: &str,
    pda_db: Option<&Path>,
    zip: &Path,
    zip_sha256: &str,
) -> Result<BackupReceipt> {
    if run_id.is_empty()
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(failed("the run id is not plain"));
    }
    let now = sha256_file(zip)
        .map_err(|e| failed(&format!("the zip could not be read ({:?})", e.kind())))?;
    if !now.eq_ignore_ascii_case(zip_sha256) {
        return Err(failed("the zip changed after it was hashed"));
    }
    let dir = root.join(run_id);
    std::fs::create_dir_all(&dir).map_err(|e| {
        failed(&format!(
            "the backup folder could not be created ({:?})",
            e.kind()
        ))
    })?;
    let mut files = 1;
    let mut bytes = copy_verified(zip, &dir.join("bundle.zip"))?;
    if let Some(db) = pda_db.filter(|p| p.is_file()) {
        bytes += copy_verified(db, &dir.join("pda.db"))?;
        files += 1;
    }
    prune(root, run_id);
    Ok(BackupReceipt { dir, files, bytes })
}

/// The native SQL backup of the legacy database into `dir/db.bak`, verified; a failure refuses the run.
pub fn native_step(sql: Option<&dyn LegacySqlSource>, dir: &Path) -> Result<Option<u64>> {
    let Some(s) = sql else { return Ok(None) };
    let file = dir.join("db.bak");
    s.native_backup(&file.to_string_lossy()).map_err(|e| {
        failed(&format!(
            "native SQL backup of the legacy database: {}",
            e.message
        ))
    })
}

/// The gate of a committing run: a verified backup first, its counts as a site event. An error stops
/// the run before any commit (the caller returns it; the handler puts the old site back online).
pub fn before_commit(
    work_dir: &Path,
    run_dir: &Path,
    pda_db: Option<&Path>,
    zip: &BundleZip,
    images: Option<&ImageInventory>,
    sql: Option<&dyn LegacySqlSource>,
    events: &RunEvents,
) -> Result<()> {
    if images.is_some_and(|i| i.unreadable > 0) {
        return Err(failed(
            "an image file could not be read, so it cannot be verified later",
        ));
    }
    let run_id = run_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let r = take_verified(
        &backup_root(work_dir),
        run_id,
        pda_db,
        &zip.path,
        &zip.sha256,
    )?;
    let native = native_step(sql, &r.dir)?;
    if let Some(i) = images {
        std::fs::write(r.dir.join("images.manifest"), &i.manifest).map_err(|e| {
            failed(&format!(
                "the image manifest could not be written ({:?})",
                e.kind()
            ))
        })?;
    }
    let mut d = Map::new();
    d.insert("files", i64::from(r.files));
    d.insert("bytes", i64::try_from(r.bytes).unwrap_or(i64::MAX));
    d.insert(
        "sql_backup_bytes",
        i64::try_from(native.unwrap_or(0)).unwrap_or(i64::MAX),
    );
    d.insert("sql_backup_verified", native.is_some());
    events.export(
        site_event_levels::INFO,
        "LEGACY_BACKUP_VERIFIED",
        &format!("backup verified: {} files", r.files),
        d,
    );
    Ok(())
}

/// Deletes the oldest backup folders beyond [`KEEP_BACKUPS`], never `keep`. Best effort: a folder
/// that cannot be deleted stays and is tried again on the next run.
fn prune(root: &Path, keep: &str) {
    let Ok(read) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = read
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir() && e.file_name() != keep)
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    dirs.sort();
    while dirs.len() >= KEEP_BACKUPS {
        let (_, old) = dirs.remove(0);
        let _ = std::fs::remove_dir_all(old);
    }
}
