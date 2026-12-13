//! Identity adoption. The 1.4.x agent enrolled with the hub and left `identity.json` (public
//! facts) and `identity.key` (DPAPI-sealed seed) in the data directory. The launcher reuses
//! that directory as is: it never enrolls, never rewrites, moves or unseals the key; it only
//! checks that an identity is there and records that it adopted it. The payload loads the same
//! files, so an in-place 1.4.x -> 2.0.0 migration keeps the agent id and credentials.

use std::fs;
use std::path::Path;

use crate::Error;

/// The public facts of an adopted identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adopted {
    /// Hub-assigned agent id.
    pub agent_id: String,
    /// Tenant code.
    pub tenant: String,
    /// Site code.
    pub site: String,
    /// Hub URLs, primary first.
    pub hub_urls: Vec<String>,
}

/// Checks the data directory holds a complete 1.x identity and reads its public facts.
/// Read-only: the identity files are never written.
pub fn adopt(data_dir: &Path) -> Result<Adopted, Error> {
    let meta = data_dir.join("identity.json");
    let key = data_dir.join("identity.key");
    let text = fs::read_to_string(&meta)
        .map_err(|e| Error::Identity(format!("identity.json: {e} (enroll with dl-agent first)")))?;
    match fs::metadata(&key) {
        Ok(m) if m.len() > 0 => {}
        _ => return Err(Error::Identity("identity.key missing or empty".into())),
    }
    let v = dl_json::parse(&text).map_err(|e| Error::Identity(format!("identity.json: {e}")))?;
    let s = |k: &str| {
        v.get(k)
            .and_then(dl_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Identity(format!("identity.json: missing {k}")))
    };
    let hub_urls: Vec<String> = v
        .get("hub_urls")
        .and_then(dl_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|u| u.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if hub_urls.is_empty() {
        return Err(Error::Identity("identity.json: missing hub_urls".into()));
    }
    Ok(Adopted {
        agent_id: s("agent_id")?,
        tenant: s("tenant")?,
        site: s("site")?,
        hub_urls,
    })
}
