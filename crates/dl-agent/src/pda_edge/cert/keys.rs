//! The host's TLS key pair: made and used by the OS, kept sealed, never sent anywhere.

use std::fmt;

use super::super::secrets::Sealer;
use super::super::{EdgeError, Layout, code};

/// An ECDSA P-256 key pair.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyPair {
    /// The private scalar.
    pub d: [u8; 32],
    /// Public point, x.
    pub x: [u8; 32],
    /// Public point, y.
    pub y: [u8; 32],
}

impl fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyPair(<redacted>)")
    }
}

/// Key generation and signing.
pub trait Keys: Send + Sync {
    /// A new pair.
    fn generate(&self) -> Result<KeyPair, String>;
    /// `r || s` over a SHA-256 digest.
    fn sign(&self, key: &KeyPair, digest: &[u8; 32]) -> Result<[u8; 64], String>;
}

/// Windows CNG. Other systems are not supported hosts for the on-site install.
#[derive(Debug, Default)]
pub struct SystemKeys;

#[cfg(not(windows))]
impl Keys for SystemKeys {
    fn generate(&self) -> Result<KeyPair, String> {
        Err("the on-site certificate needs a Windows host".into())
    }
    fn sign(&self, _: &KeyPair, _: &[u8; 32]) -> Result<[u8; 64], String> {
        Err("the on-site certificate needs a Windows host".into())
    }
}

fn failed(what: &str, e: impl fmt::Display) -> EdgeError {
    EdgeError::new(code::CERT_FAILED, format!("{what}: {e}"))
}

/// The host's key, made on first use and stored sealed under `secrets/`. A stored key that cannot
/// be opened is an error, never silently replaced.
pub(super) fn load_or_create(
    layout: &Layout,
    keys: &dyn Keys,
    sealer: &dyn Sealer,
) -> Result<KeyPair, EdgeError> {
    let path = layout.secrets().join("tls.key");
    match std::fs::read(&path) {
        Ok(blob) => {
            let plain = sealer.unseal(&blob)?;
            let bytes: &[u8; 96] = plain
                .as_slice()
                .try_into()
                .map_err(|_| failed("stored TLS key", "wrong length"))?;
            let part = |i: usize| {
                let mut out = [0; 32];
                out.copy_from_slice(&bytes[i * 32..(i + 1) * 32]);
                out
            };
            Ok(KeyPair {
                d: part(0),
                x: part(1),
                y: part(2),
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = keys.generate().map_err(|e| failed("make the TLS key", e))?;
            let sealed = sealer.seal(&[key.d, key.x, key.y].concat())?;
            crate::store::write_bytes(&path, &sealed).map_err(|e| failed("save the TLS key", e))?;
            crate::identity::restrict_file(&path).map_err(|e| failed("restrict the TLS key", e))?;
            Ok(key)
        }
        Err(e) => Err(failed("read the TLS key", e)),
    }
}
