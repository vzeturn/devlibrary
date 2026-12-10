//! What the host does with an issued certificate: check it, write the PEM pair, point Kestrel
//! at it. Every certificate gets its own file names, so a renewal changes Kestrel's
//! configuration and the API reloads it without a restart.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use dl_hash::{Digest, Sha256};
use dl_json::{Map, Value, json};

use super::super::{API_LOCAL_PORT, EdgeError, Layout, code};
use super::der;
use super::keys::KeyPair;

/// The certificate in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Current {
    pub name: String,
    /// Unix seconds.
    pub not_after: u64,
    pub cert: PathBuf,
    pub key: PathBuf,
}

fn failed(what: &str, e: impl std::fmt::Display) -> EdgeError {
    EdgeError::new(code::CERT_FAILED, format!("{what}: {e}"))
}

fn refused(why: &str) -> EdgeError {
    EdgeError::new(code::CERT_FAILED, format!("certificate refused: {why}"))
}

fn dir(layout: &Layout) -> PathBuf {
    layout.root.join("tls")
}

fn files(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("cert-{id}.pem")),
        dir.join(format!("key-{id}.pem")),
    )
}

/// The record of the certificate in use, with its file id.
fn record(layout: &Layout) -> Result<Option<(String, Current)>, EdgeError> {
    let dir = dir(layout);
    let text = match std::fs::read_to_string(dir.join("current.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed("read current.json", e)),
    };
    let value = dl_json::parse(&text).map_err(|e| failed("parse current.json", e))?;
    let text_of = |k: &str| value.get(k).and_then(Value::as_str);
    let (Some(name), Some(id), Some(not_after)) = (
        text_of("name"),
        text_of("id"),
        value.get("not_after").and_then(Value::as_u64),
    ) else {
        return Err(failed("current.json", "missing fields"));
    };
    let (cert, key) = files(&dir, id);
    Ok(Some((
        id.to_string(),
        Current {
            name: name.to_string(),
            not_after,
            cert,
            key,
        },
    )))
}

/// The certificate in use; `None` when there is none or its files are gone.
pub(super) fn current(layout: &Layout) -> Result<Option<Current>, EdgeError> {
    Ok(record(layout)?
        .map(|(_, c)| c)
        .filter(|c| c.cert.is_file() && c.key.is_file()))
}

/// Checks `chain` against the host's key and `name`, writes it and makes it current. The one
/// before it stays on disk; older ones are removed.
pub(super) fn install(
    layout: &Layout,
    key: &KeyPair,
    name: &str,
    chain: &str,
    now: u64,
) -> Result<Current, EdgeError> {
    let leaf = der::leaf(chain).ok_or_else(|| refused("not a certificate chain"))?;
    if leaf.spki != der::spki(&key.x, &key.y) {
        return Err(refused("it is for another key"));
    }
    if !leaf.names.iter().any(|n| n == name) {
        return Err(refused("it is for another name"));
    }
    if leaf.not_after <= now {
        return Err(refused("it has expired"));
    }
    let previous = record(layout)?.map(|(id, _)| id);
    let hash = dl_encoding::hex::encode(Sha256::digest(chain.as_bytes()));
    let id = &hash[..16];
    let dir = dir(layout);
    let (cert, key_path) = files(&dir, id);
    let save = |path: &Path, bytes: &[u8]| {
        crate::store::write_bytes(path, bytes).map_err(|e| failed("write the PEM pair", e))
    };
    save(
        &key_path,
        der::private_key_pem(&key.d, &key.x, &key.y).as_bytes(),
    )?;
    crate::identity::restrict_file(&key_path).map_err(|e| failed("restrict the key file", e))?;
    save(&cert, chain.as_bytes())?;
    let mut entry = Map::new();
    entry.insert("name".to_string(), Value::from(name));
    entry.insert("id".to_string(), Value::from(id));
    entry.insert("not_after".to_string(), Value::from(leaf.not_after));
    crate::store::write_json(&dir.join("current.json"), &Value::from(entry))
        .map_err(|e| failed("write current.json", e))?;
    prune(&dir, &[Some(id), previous.as_deref()])?;
    Ok(Current {
        name: name.to_string(),
        not_after: leaf.not_after,
        cert,
        key: key_path,
    })
}

/// Removes PEM files whose id is not in `keep`.
fn prune(dir: &Path, keep: &[Option<&str>]) -> Result<(), EdgeError> {
    for entry in std::fs::read_dir(dir).map_err(|e| failed("list the tls folder", e))? {
        let entry = entry.map_err(|e| failed("list the tls folder", e))?;
        let file = entry.file_name();
        let id = file.to_str().and_then(|n| {
            n.strip_prefix("cert-")
                .or_else(|| n.strip_prefix("key-"))?
                .strip_suffix(".pem")
        });
        if let Some(id) = id
            && !keep.contains(&Some(id))
        {
            std::fs::remove_file(entry.path()).map_err(|e| failed("remove an old PEM file", e))?;
        }
    }
    Ok(())
}

/// Kestrel: plain HTTP for the health probe, TLS on the LAN address and on loopback.
fn kestrel(ip: Ipv4Addr, current: &Current) -> Value {
    let cert = current.cert.display().to_string();
    let key = current.key.display().to_string();
    let tls = |address: String| {
        json!({
            "Url": (format!("https://{address}:443")),
            "Certificate": { "Path": (cert.clone()), "KeyPath": (key.clone()) }
        })
    };
    let local = format!("http://127.0.0.1:{API_LOCAL_PORT}");
    let lan = tls(ip.to_string());
    let loopback = tls("127.0.0.1".to_string());
    json!({
        "Endpoints": {
            "Local": { "Url": local },
            "Lan": lan,
            "Loopback": loopback
        }
    })
}

/// Sets the `Kestrel` section of the installed app's production settings, leaving the rest
/// alone. `false` when the app is not installed. A settings file that does not parse is an
/// error, never overwritten.
pub(super) fn ensure_config(
    layout: &Layout,
    ip: Ipv4Addr,
    current: &Current,
) -> Result<bool, EdgeError> {
    let app = layout.app_current();
    if !app.is_dir() {
        return Ok(false);
    }
    let path = app.join("appsettings.Production.json");
    let mut settings = match std::fs::read_to_string(&path) {
        Ok(t) => dl_json::parse(t.trim_start_matches('\u{feff}'))
            .map_err(|e| failed("parse appsettings.Production.json", e))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::from(Map::new()),
        Err(e) => return Err(failed("read appsettings.Production.json", e)),
    };
    let wanted = kestrel(ip, current);
    let Some(object) = settings.as_object_mut() else {
        return Err(failed("appsettings.Production.json", "not an object"));
    };
    if object.get("Kestrel") == Some(&wanted) {
        return Ok(true);
    }
    object.insert("Kestrel".to_string(), wanted);
    crate::store::write_json(&path, &settings)
        .map_err(|e| failed("write appsettings.Production.json", e))?;
    Ok(true)
}
