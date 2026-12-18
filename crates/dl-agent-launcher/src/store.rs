//! The versioned payload store: `versions/<ver>/payload.bin` plus two pointer files,
//! `current` and `previous`, each replaced atomically (write temp, rename).

use std::fs;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::manifest::Kind;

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
    /// Remembers a rolled-back version so the next poll does not install it again.
    fn reject(&mut self, _version: &str) -> Result<(), Error> {
        Ok(())
    }
    /// Whether [`Store::reject`] was called for `version`.
    fn is_rejected(&self, _version: &str) -> bool {
        false
    }
}

/// File-system store rooted at e.g. `%ProgramData%\\dl-agent`.
pub struct FsStore {
    root: PathBuf,
    kind: Kind,
}

fn io(what: &str, e: std::io::Error) -> Error {
    Error::Store(format!("{what}: {e}"))
}

impl FsStore {
    /// Opens (creating) the payload store.
    pub fn open(root: &Path) -> Result<FsStore, Error> {
        FsStore::open_kind(root, Kind::Payload)
    }

    /// Opens (creating) the store of one package kind: payloads live in `versions/` with
    /// pointers `current`/`previous`, content packs in `content/` with `content-current`/
    /// `content-previous`. The launcher itself is never staged here (see `selfupdate`).
    pub fn open_kind(root: &Path, kind: Kind) -> Result<FsStore, Error> {
        if kind == Kind::Launcher {
            return Err(Error::Store("the launcher has no version store".into()));
        }
        let s = FsStore {
            root: root.to_path_buf(),
            kind,
        };
        fs::create_dir_all(s.dir()).map_err(|e| io("create store", e))?;
        Ok(s)
    }

    fn dir(&self) -> PathBuf {
        self.root.join(match self.kind {
            Kind::Content => "content",
            _ => "versions",
        })
    }

    fn ptr(&self, name: &str) -> String {
        match self.kind {
            Kind::Content => format!("content-{name}"),
            _ => name.to_string(),
        }
    }

    fn is_staged(&self, version: &str) -> bool {
        match self.kind {
            Kind::Content => self.dir().join(version).is_dir(),
            _ => self.payload_path(version).exists(),
        }
    }

    /// Path of a staged payload binary.
    pub fn payload_path(&self, version: &str) -> PathBuf {
        self.dir().join(version).join("payload.bin")
    }

    /// Directory of a staged content pack.
    pub fn content_dir(&self, version: &str) -> PathBuf {
        self.dir().join(version)
    }

    fn read_ptr(&self, name: &str) -> Option<String> {
        let t = fs::read_to_string(self.root.join(self.ptr(name))).ok()?;
        let t = t.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn write_ptr(&self, name: &str, value: Option<&str>) -> Result<(), Error> {
        let name = self.ptr(name);
        let dst = self.root.join(&name);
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

impl FsStore {
    /// Extracts a content pack (zip) into `content/<version>/`: into a temp dir first, then
    /// one rename, so a half-extracted pack is never visible as a version.
    fn stage_content(&self, version: &str, bytes: &[u8]) -> Result<(), Error> {
        let tmp = self.dir().join(format!("{version}.tmp"));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(|e| io("create pack dir", e))?;
        let mut zip = dl_zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| Error::Store(format!("content pack: {e}")))?;
        if let Err(e) = zip.extract_to(&tmp, &dl_zip::ExtractLimits::default()) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(Error::Store(format!("content pack: {e}")));
        }
        let dst = self.dir().join(version);
        let _ = fs::remove_dir_all(&dst);
        fs::rename(&tmp, &dst).map_err(|e| io("activate pack", e))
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
        if self.kind == Kind::Content {
            return self.stage_content(version, bytes);
        }
        let dir = self.dir().join(version);
        fs::create_dir_all(&dir).map_err(|e| io("create version dir", e))?;
        let path = dir.join("payload.bin");
        fs::write(&path, bytes).map_err(|e| io("write payload", e))?;
        // RT-3936: a Linux payload is started as a child process, so it needs the exec bit.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .map_err(|e| io("mark payload executable", e))?;
        }
        Ok(())
    }
    fn flip(&mut self, version: &str) -> Result<(), Error> {
        safe_version(version)?;
        if !self.is_staged(version) {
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
                fs::remove_dir_all(self.dir().join(&v)).map_err(|e| io("prune", e))?;
            }
        }
        Ok(())
    }
    fn reject(&mut self, version: &str) -> Result<(), Error> {
        let mut list = match fs::read_to_string(self.root.join(self.ptr("rejected"))) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            // Writing over a list that could not be read would forget its versions.
            Err(e) => return Err(io("read rejected list", e)),
        };
        if list.lines().any(|v| v == version) {
            return Ok(());
        }
        list.push_str(version);
        list.push('\n');
        self.write_ptr("rejected", Some(&list))
    }
    fn is_rejected(&self, version: &str) -> bool {
        self.read_ptr("rejected")
            .is_some_and(|l| l.lines().any(|v| v == version))
    }
    fn versions(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.dir())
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
