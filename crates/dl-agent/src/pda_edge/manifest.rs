//! The pinned runtime and Postgres, and the release artifact's own hash.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use dl_hash::{Digest, Sha256};
use dl_json::{Value, json};

use super::{EdgeError, code, io_err};

const EMBEDDED: &str = include_str!("pins.json");

/// One pinned download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// File family.
    pub name: String,
    /// Pinned version.
    pub version: String,
    /// Where the operator fetches it (nothing is downloaded here).
    pub url: String,
    /// Lower-case hex SHA-256; empty = not pinned yet.
    pub sha256: String,
}

impl Pin {
    /// JSON for state / status.
    pub fn summary(&self) -> Value {
        json!({"version": self.version.clone(), "sha256": self.sha256.clone()})
    }
}

/// The two pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// ASP.NET Core 10 x64 runtime.
    pub runtime: Pin,
    /// PostgreSQL 18 EDB x64 binaries.
    pub postgres: Pin,
}

fn pin(v: &Value, key: &str) -> Result<Pin, EdgeError> {
    let o = v
        .get(key)
        .ok_or_else(|| EdgeError::new(code::INSTALL_FAILED, format!("manifest: no {key}")))?;
    let s = |k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EdgeError::new(code::INSTALL_FAILED, format!("manifest: {key}.{k}")))
    };
    Ok(Pin {
        name: s("name")?,
        version: s("version")?,
        url: s("url")?,
        sha256: s("sha256")?.to_ascii_lowercase(),
    })
}

impl Manifest {
    /// Parses manifest JSON.
    pub fn parse(text: &str) -> Result<Manifest, EdgeError> {
        let v = dl_json::parse(text)
            .map_err(|e| EdgeError::new(code::INSTALL_FAILED, format!("manifest: {e}")))?;
        Ok(Manifest {
            runtime: pin(&v, "runtime")?,
            postgres: pin(&v, "postgres")?,
        })
    }

    /// The pins built into this binary.
    pub fn embedded() -> Result<Manifest, EdgeError> {
        Manifest::parse(EMBEDDED)
    }
}

fn hash_reader(mut r: impl Read) -> std::io::Result<String> {
    let mut h = Sha256::default();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(dl_encoding::hex::encode(h.finalize()))
}

/// Refuses unless `file` hashes to the pin.
pub fn verify_pin(pin: &Pin, file: &Path) -> Result<(), EdgeError> {
    if pin.sha256.is_empty() {
        return Err(EdgeError::new(
            code::PIN_UNSET,
            format!("{} {} has no pinned SHA-256", pin.name, pin.version),
        ));
    }
    let f = fs::File::open(file)
        .map_err(|e| io_err(code::INSTALL_FAILED, &format!("open {}", file.display()), e))?;
    let got = hash_reader(f)
        .map_err(|e| io_err(code::INSTALL_FAILED, &format!("read {}", file.display()), e))?;
    if got != pin.sha256 {
        return Err(EdgeError::new(
            code::HASH_MISMATCH,
            format!(
                "{} {}: SHA-256 {got} does not match the pinned {}",
                pin.name, pin.version, pin.sha256
            ),
        ));
    }
    Ok(())
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            walk(&p, base, out)?;
        } else {
            let rel = p.strip_prefix(base).unwrap_or(&p);
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel != "artifact.json" {
                out.push((rel, p));
            }
        }
    }
    Ok(())
}

/// The release hash: SHA-256 over sorted `<hex>  <relative/path>\n` lines of every file
/// except artifact.json. (The format is this module's; the build side must write the same.)
pub fn artifact_sha256(dir: &Path) -> Result<String, EdgeError> {
    let bad = |e: std::io::Error| io_err(code::ARTIFACT_INVALID, &dir.display().to_string(), e);
    let mut files = Vec::new();
    walk(dir, dir, &mut files).map_err(bad)?;
    files.sort();
    let mut lines = String::new();
    for (rel, p) in files {
        let f = fs::File::open(&p).map_err(bad)?;
        lines.push_str(&format!("{}  {rel}\n", hash_reader(f).map_err(bad)?));
    }
    Ok(dl_encoding::hex::encode(Sha256::digest(lines.as_bytes())))
}

/// Checks the files against artifact.json `artifactSha256`; returns that hash.
pub fn verify_artifact(dir: &Path) -> Result<String, EdgeError> {
    let meta = crate::store::read_json(&dir.join("artifact.json"))
        .map_err(|e| EdgeError::new(code::ARTIFACT_INVALID, format!("artifact.json: {e}")))?
        .ok_or_else(|| EdgeError::new(code::ARTIFACT_INVALID, "artifact.json is missing"))?;
    let want = meta
        .get("artifactSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| EdgeError::new(code::ARTIFACT_INVALID, "artifact.json: no artifactSha256"))?
        .to_ascii_lowercase();
    let got = artifact_sha256(dir)?;
    if got != want {
        return Err(EdgeError::new(
            code::HASH_MISMATCH,
            format!("artifact files hash to {got}, artifact.json says {want}"),
        ));
    }
    Ok(got)
}
