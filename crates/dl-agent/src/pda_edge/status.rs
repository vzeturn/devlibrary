//! `status`: a JSON document, no side effects.

use dl_json::{Value, json};

use super::services::Services;
use super::{EdgeError, Layout, SERVICE_API, SERVICE_PG, read_state};

/// Both services' states, the active release hash and the pinned versions.
pub fn status(l: &Layout, svc: &dyn Services) -> Result<Value, EdgeError> {
    let st = read_state(l)?;
    let get = |k: &str| {
        st.as_ref()
            .and_then(|s| s.get(k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    Ok(json!({
        "installed": st.is_some(),
        "services": {
            SERVICE_API: svc.state(SERVICE_API)?.word(),
            SERVICE_PG: svc.state(SERVICE_PG)?.word(),
        },
        "artifactSha256": get("artifactSha256"),
        "pins": {"runtime": get("runtime"), "postgres": get("postgres")},
    }))
}
