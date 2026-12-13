//! First start after the migration release. The 1.4.x updater installs the launcher exe over
//! the old agent exe exactly once (the service entry is unchanged); that exe carries the 2.x
//! payload inside. On its first start the launcher stages the embedded payload and makes it
//! current, so no second download or SCM change is needed. Later starts do nothing.

use crate::Error;
use crate::store::Store;

/// Stages and activates the embedded payload when the store has no current version.
/// Returns the version that was installed, or `None` when a payload is already current.
pub fn install_embedded<S: Store>(
    store: &mut S,
    version: &str,
    payload: &[u8],
) -> Result<Option<String>, Error> {
    if store.current().is_some() {
        return Ok(None);
    }
    store.stage(version, payload)?;
    store.flip(version)?;
    Ok(Some(version.to_string()))
}
