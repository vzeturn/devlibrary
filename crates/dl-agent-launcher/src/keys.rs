//! Release public keys built into the launcher (same spec as dl-agent's DL_AGENT_RELEASE_KEYS).

use crate::Error;
use crate::manifest::TrustedKeys;
use dl_encoding::base64::STANDARD as B64;

/// Parses "id:base64,id2:base64" into trusted keys. An empty spec yields no keys (every
/// update is then refused); a malformed entry is an error, never silently skipped.
pub fn trusted_from_spec(spec: &str) -> Result<TrustedKeys, Error> {
    let mut keys = TrustedKeys::default();
    for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (id, b64) = entry.split_once(':').ok_or_else(|| {
            Error::Signature(format!("release key entry {entry:?} is not id:key"))
        })?;
        let raw = B64
            .decode(b64.trim())
            .map_err(|_| Error::Signature(format!("release key {id}: not base64")))?;
        let raw: [u8; 32] = raw
            .try_into()
            .map_err(|_| Error::Signature(format!("release key {id}: not 32 bytes")))?;
        keys = keys.with_key(id.trim(), &raw)?;
    }
    Ok(keys)
}
