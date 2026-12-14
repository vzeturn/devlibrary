//! Release guard: a release build must carry release public keys (1.4.51 shipped with
//! DL_AGENT_RELEASE_KEYS empty, so no agent could verify an update). Dev and test builds are unaffected.
//! Escape hatch for a deliberate keyless release-profile build: DL_AGENT_ALLOW_NO_KEYS=1.
fn main() {
    println!("cargo:rerun-if-env-changed=DL_AGENT_RELEASE_KEYS");
    println!("cargo:rerun-if-env-changed=DL_AGENT_ALLOW_NO_KEYS");
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let keys = std::env::var("DL_AGENT_RELEASE_KEYS").unwrap_or_default();
    let allow = std::env::var("DL_AGENT_ALLOW_NO_KEYS").as_deref() == Ok("1");
    if let Err(why) = guard(&profile, &keys, allow) {
        panic!(
            "release build refused: DL_AGENT_RELEASE_KEYS {why}. Set it to \"rel-20xx:<base64 public key>[,...]\" \
             (default file ~/.config/devlibrary-agent-hub/release.pub); without it no agent can verify an update."
        );
    }
}

/// The build decision: only the release profile needs keys, unless explicitly waived.
#[allow(dead_code)] // also compiled by tests/build_guard.rs
pub fn guard(profile: &str, keys: &str, allow_no_keys: bool) -> Result<(), String> {
    if profile != "release" || allow_no_keys {
        return Ok(());
    }
    check(keys)
}

/// Every comma-separated entry must be `rel-20xx:<base64>`, and there must be at least one.
fn check(keys: &str) -> Result<(), String> {
    let mut n = 0;
    for entry in keys.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let Some((id, b64)) = entry.split_once(':') else {
            return Err("has an entry without id:key form".into());
        };
        let ok_id = id.len() == 8
            && id.starts_with("rel-20")
            && id[6..].bytes().all(|b| b.is_ascii_digit());
        if !ok_id {
            return Err("has a key id that is not rel-20xx".into());
        }
        let b64 = b64.trim();
        let ok_key = b64.len() >= 43
            && b64.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
            });
        if !ok_key {
            return Err("has a malformed public key".into());
        }
        n += 1;
    }
    if n == 0 {
        return Err("is empty".into());
    }
    Ok(())
}
