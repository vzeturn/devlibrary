//! The versioned payload store: `versions/<ver>/payload.bin` plus two pointer files,
//! `current` and `previous`, each replaced atomically (write temp, rename).

use std::fs;
use std::path::{Path, PathBuf};

use crate::Error;

/// Storage port. A flip is the only way the current pointer moves.
pub trait Store {
    /// The running version, if any.
    fn current(&self) -> Option<String>;
    /// The version to roll back to, if any.
    fn previous(&self) -> Option<String>;
    /// Writes a package into its own version dir (never touches the pointers).
    fn stage(&mut self, version: &str, bytes: &[u8]) -> Result<(), Error>;
    /// Atomically makes `version` current and the old current previous.
    fn flip(&mut self, version: &str) -> Result<(), Error>;
    /// Atomically makes previous current again (and clears previous).
    fn rollback(&mut self) -> Result<(), Error>;
    /// Deletes every staged version except `keep`.
    fn prune(&mut self, keep: &[String]) -> Result<(), Error>;
    /// Staged versions.
    fn versions(&self) -> Vec<String>;
}

/// File-system store rooted at e.g. `%ProgramData%\\dl-agent`.
pub struct FsStore {
    root: PathBuf,
}

fn io(what: &str, e: std::io::Error) -> Error {
    Error::Store(format!("{what}: {e}"))
}

impl FsStore {
    /// Opens (creating) a store.
    pub fn open(root: &Path) -> Result<FsStore, Error> {
        fs::create_dir_all(root.join("versions")).map_err(|e| io("create store", e))?;
        Ok(FsStore {
            root: root.to_path_buf(),
        })
    }

    /// Path of a staged payload binary.
    pub fn payload_path(&self, version: &str) -> PathBuf {
        self.root.join("versions").join(version).join("payload.bin")
    }

    fn read_ptr(&self, name: &str) -> Option<String> {
        let t = fs::read_to_string(self.root.join(name)).ok()?;
        let t = t.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn write_ptr(&self, name: &str, value: Option<&str>) -> Result<(), Error> {
        let dst = self.root.join(name);
        match value {
            Some(v) => {
                let tmp = self.root.join(format!("{name}.tmp"));
                fs::write(&tmp, v).map_err(|e| io("write pointer", e))?;
                fs::rename(&tmp, &dst).map_err(|e| io("swap pointer", e))
            }
            None => match fs::remove_file(&dst) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io("clear pointer", e)),
                _ => Ok(()),
            },
        }
    }
}

fn safe_version(v: &str) -> Result<(), Error> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(Error::Store(format!("unsafe version {v:?}")));
    }
    Ok(())
}

impl Store for FsStore {
    fn current(&self) -> Option<String> {
        self.read_ptr("current")
    }
    fn previous(&self) -> Option<String> {
        self.read_ptr("previous")
    }
    fn stage(&mut self, version: &str, bytes: &[u8]) -> Result<(), Error> {
        safe_version(version)?;
        let dir = self.root.join("versions").join(version);
        fs::create_dir_all(&dir).map_err(|e| io("create version dir", e))?;
        fs::write(dir.join("payload.bin"), bytes).map_err(|e| io("write payload", e))
    }
    fn flip(&mut self, version: &str) -> Result<(), Error> {
        safe_version(version)?;
        if !self.payload_path(version).exists() {
            return Err(Error::Store(format!("{version} is not staged")));
        }
        // previous first: a crash between the two leaves current untouched and valid.
        let cur = self.current();
        self.write_ptr("previous", cur.as_deref())?;
        self.write_ptr("current", Some(version))
    }
    fn rollback(&mut self) -> Result<(), Error> {
        let prev = self
            .previous()
            .ok_or_else(|| Error::Store("no previous version".into()))?;
        self.write_ptr("current", Some(&prev))?;
        self.write_ptr("previous", None)
    }
    fn prune(&mut self, keep: &[String]) -> Result<(), Error> {
        for v in self.versions() {
            if !keep.contains(&v) {
                fs::remove_dir_all(self.root.join("versions").join(&v))
                    .map_err(|e| io("prune", e))?;
            }
        }
        Ok(())
    }
    fn versions(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.root.join("versions"))
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }
}
