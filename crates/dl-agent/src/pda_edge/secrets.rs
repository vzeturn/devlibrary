//! The two Postgres passwords: generated on site, sealed, never logged.

use std::fmt;
use std::fs;

use super::{EdgeError, Layout, code, io_err};

/// DPAPI entropy: binds the sealed files to this use.
const ENTROPY: &[u8] = b"dl-agent pda-edge v1";
const MIG_FILE: &str = "pg-mig.sealed";
const APP_FILE: &str = "pg-app.sealed";

/// Seals and opens secrets (DPAPI machine scope on Windows; a fake in tests).
pub trait Sealer {
    /// Seals `data`.
    fn seal(&self, data: &[u8]) -> Result<Vec<u8>, EdgeError>;
    /// Opens a sealed blob.
    fn unseal(&self, blob: &[u8]) -> Result<Vec<u8>, EdgeError>;
}

/// [`Sealer`] over `identity::seal` (no protection outside Windows, mode 0600 file).
#[derive(Debug, Default)]
pub struct DpapiSealer;

impl Sealer for DpapiSealer {
    fn seal(&self, data: &[u8]) -> Result<Vec<u8>, EdgeError> {
        crate::identity::seal(data, ENTROPY)
            .map_err(|e| EdgeError::new(code::SECRETS_FAILED, e.to_string()))
    }
    fn unseal(&self, blob: &[u8]) -> Result<Vec<u8>, EdgeError> {
        crate::identity::unseal(blob, ENTROPY)
            .map_err(|e| EdgeError::new(code::SECRETS_FAILED, e.to_string()))
    }
}

/// A secret text; Debug never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(v: String) -> Secret {
        Secret(v)
    }
    /// The value; pass it to a child process, never to a log or an argument list.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Both passwords.
#[derive(Debug, Clone)]
pub struct EdgeSecrets {
    /// The migration role (also the cluster superuser).
    pub mig: Secret,
    /// The application role.
    pub app: Secret,
}

fn password() -> Result<Secret, EdgeError> {
    let b: [u8; 32] = dl_rand::secure_bytes()
        .map_err(|e| EdgeError::new(code::SECRETS_FAILED, format!("no OS randomness: {e}")))?;
    Ok(Secret(dl_encoding::hex::encode(b)))
}

/// Two fresh passwords.
pub fn generate() -> Result<EdgeSecrets, EdgeError> {
    Ok(EdgeSecrets {
        mig: password()?,
        app: password()?,
    })
}

/// Seals both into the secrets folder.
pub fn save(layout: &Layout, sealer: &dyn Sealer, s: &EdgeSecrets) -> Result<(), EdgeError> {
    let dir = layout.secrets();
    fs::create_dir_all(&dir).map_err(|e| io_err(code::SECRETS_FAILED, "create secrets dir", e))?;
    for (name, secret) in [(MIG_FILE, &s.mig), (APP_FILE, &s.app)] {
        let p = dir.join(name);
        crate::store::write_bytes(&p, &sealer.seal(secret.expose().as_bytes())?)
            .map_err(|e| EdgeError::new(code::SECRETS_FAILED, format!("write {name}: {e}")))?;
        crate::identity::restrict_file(&p)
            .map_err(|e| EdgeError::new(code::SECRETS_FAILED, e.to_string()))?;
    }
    Ok(())
}

fn open(layout: &Layout, sealer: &dyn Sealer, name: &str) -> Result<Secret, EdgeError> {
    let blob = fs::read(layout.secrets().join(name))
        .map_err(|e| io_err(code::SECRETS_FAILED, &format!("read {name}"), e))?;
    let plain = sealer.unseal(&blob)?;
    String::from_utf8(plain)
        .map(Secret)
        .map_err(|_| EdgeError::new(code::SECRETS_FAILED, format!("{name} is not text")))
}

/// Opens the migration password.
pub fn load_mig(layout: &Layout, sealer: &dyn Sealer) -> Result<Secret, EdgeError> {
    open(layout, sealer, MIG_FILE)
}

/// Opens the application password.
pub fn load_app(layout: &Layout, sealer: &dyn Sealer) -> Result<Secret, EdgeError> {
    open(layout, sealer, APP_FILE)
}
