//! `<data>/logs/launcher.log`: a Windows service has no console, so stderr alone is lost.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Past this size the log moves to `launcher.log.old` (one older file is kept).
const MAX_BYTES: u64 = 1024 * 1024;

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// Sends later [`line`] calls to the log file under `data_dir` as well.
pub fn init(data_dir: &Path) {
    let _ = PATH.set(data_dir.join("logs").join("launcher.log"));
}

/// Writes one line to stderr and, after [`init`], to the log file.
pub fn line(msg: &str) {
    eprintln!("dl-agent-launcher: {msg}");
    if let Some(path) = PATH.get()
        && let Err(e) = append(path, msg)
    {
        eprintln!("dl-agent-launcher: cannot write {}: {e}", path.display());
    }
}

fn append(path: &Path, msg: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(path).is_ok_and(|m| m.len() >= MAX_BYTES) {
        fs::rename(path, path.with_extension("log.old"))?;
    }
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{at} {msg}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_appended_and_a_full_log_is_rotated_once() {
        let dir = std::env::temp_dir().join(format!("dl-launcher-log-{}", std::process::id()));
        let path = dir.join("logs").join("launcher.log");
        let _ = fs::remove_dir_all(&dir);
        append(&path, "one").unwrap();
        append(&path, "two").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().count() == 2 && text.ends_with(" two\n"));
        fs::write(&path, vec![b'x'; MAX_BYTES as usize]).unwrap();
        append(&path, "three").unwrap();
        assert!(fs::read_to_string(&path).unwrap().ends_with(" three\n"));
        assert_eq!(
            fs::metadata(path.with_extension("log.old")).unwrap().len(),
            MAX_BYTES
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
