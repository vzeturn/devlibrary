//! Progress of a legacy migration for the heartbeat (RT-1930): the run writes a small JSON file,
//! the module mirrors it into its metrics (`legacy_*`), so the hub and the customer page show the stage and
//! image n/N without reading site events. Counts and names of stages only; never a path or a row.

use std::path::{Path, PathBuf};

use dl_json::{Map, Value};

use super::auto::auto_dir;
use crate::util::stj;

/// Stages in the order a run passes them.
pub mod stage {
    /// Reading the legacy store.
    pub const EXPORT: &str = "export";
    /// Backup and verify.
    pub const BACKUP: &str = "backup";
    /// Uploading the bundle and the cloud commit.
    pub const UPLOAD: &str = "upload";
    /// Item images.
    pub const IMAGES: &str = "images";
    /// Everything done.
    pub const DONE: &str = "done";
}

/// What the heartbeat shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// A [`stage`] name.
    pub stage: String,
    /// `running`, `done`, `failed` or `partial`.
    pub state: String,
    /// A stable code when failed or partial.
    pub code: String,
    /// Images handled so far.
    pub images_done: u64,
    /// Images to handle.
    pub images_total: u64,
    /// Bytes of the images handled so far.
    pub images_bytes_done: u64,
    /// Bytes of all images to handle.
    pub images_bytes_total: u64,
}

/// `<data dir>/legacy-auto/progress.json` for a work folder `<data dir>/legacy-export`.
pub fn file_of_work(work_dir: &Path) -> PathBuf {
    auto_dir(work_dir).join("progress.json")
}

/// Writes the progress atomically (temp file and rename); an error is returned to be logged by the caller.
pub fn write(work_dir: &Path, p: &Progress) -> std::io::Result<()> {
    let file = file_of_work(work_dir);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut m = Map::new();
    m.insert("stage", p.stage.as_str());
    m.insert("state", p.state.as_str());
    m.insert("code", p.code.as_str());
    for (k, v) in [
        ("images_done", p.images_done),
        ("images_total", p.images_total),
        ("images_bytes_done", p.images_bytes_done),
        ("images_bytes_total", p.images_bytes_total),
    ] {
        m.insert(k, i64::try_from(v).unwrap_or(i64::MAX));
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, Value::Object(m).to_string())?;
    std::fs::rename(&tmp, &file)
}

/// Writes one progress state; a write failure is logged, never fatal (progress is informational).
pub fn set(work_dir: &Path, stage: &str, state: &str, code: &str, log: &crate::reporting::Logger) {
    let p = Progress {
        stage: stage.to_owned(),
        state: state.to_owned(),
        code: code.to_owned(),
        ..Progress::default()
    };
    if let Err(e) = write(work_dir, &p) {
        log.warn(
            "The legacy progress file could not be written ({Kind})",
            &[crate::reporting::Value::from(format!("{:?}", e.kind()))],
        );
    }
}

/// Heartbeat metrics (`legacy_stage`, `legacy_state`, `legacy_images_done` ...) of the file under `data_dir`;
/// empty when no migration ran here; an unreadable file is a `legacy_progress_error` metric, never zeros.
pub fn metrics(data_dir: &Path) -> Vec<(String, Value)> {
    let file = data_dir.join("legacy-auto").join("progress.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            return vec![(
                "legacy_progress_error".to_owned(),
                Value::from(format!("{:?}", e.kind())),
            )];
        }
    };
    let Ok(Value::Object(o)) = stj::parse(&text) else {
        return vec![(
            "legacy_progress_error".to_owned(),
            Value::from("unreadable"),
        )];
    };
    o.iter()
        .map(|(k, v)| (format!("legacy_{k}"), v.clone()))
        .collect()
}
