//! The operation manifest of the module: every thing the MM-EINVOICE Go agent did, and where
//! dl-agent does it now (`parity`, `replaced`, `new` or `dropped`). It is the table RT-2019 uses to
//! move a customer from the Go agent to dl-agent without losing an operation, embedded from
//! `assets/ops-manifest.json` and served by the hub command `einvoice.ops`.
//!
//! Hub commands (`kind: "command"`) must match [`COMMAND_KINDS`], the kinds the module answers;
//! a test fails when either side drifts.

use dl_json::Value;

/// The manifest this build carries.
pub const EMBEDDED: &str = include_str!("../assets/ops-manifest.json");

/// The manifest format this build reads.
pub const MANIFEST_VERSION: i64 = 1;

/// The `einvoice.<kind>` hub commands the module answers.
pub const COMMAND_KINDS: [&str; 9] = [
    "status",
    "collect_now",
    "selftest",
    "collect_dry_run",
    "writeback_probe",
    "sweep_probe",
    "install_collectors",
    "diagnose",
    "ops",
];

/// What an op is.
pub const KINDS: [&str; 4] = ["loop", "command", "tool", "hub"];
/// What an op changes.
pub const EFFECTS: [&str; 3] = ["none", "read", "write"];
/// How an op compares with the Go agent.
pub const STATUSES: [&str; 4] = ["parity", "replaced", "new", "dropped"];

/// One manifest entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    /// `collect.cycle`, or the command kind for `kind: "command"`.
    pub name: String,
    /// One of [`KINDS`].
    pub kind: String,
    /// One of [`EFFECTS`]: `none` touches nothing, `read` only reads SMILE, `write` changes
    /// SMILE, the platform or local state.
    pub effect: String,
    /// The Go agent code it replaces ("—" for a new op).
    pub go: String,
    /// Where it lives in this crate or dl-agent.
    pub rust: String,
    /// One of [`STATUSES`].
    pub status: String,
    /// What differs or must be checked.
    pub notes: String,
}

/// The decoded, validated embedded manifest.
///
/// # Errors
/// The text is not a manifest of this version, or an entry is malformed or repeated.
pub fn manifest() -> Result<Vec<Op>, String> {
    parse(EMBEDDED)
}

fn parse(text: &str) -> Result<Vec<Op>, String> {
    let v = dl_json::parse(text).map_err(|e| format!("ops manifest: {e}"))?;
    let version = v.get("manifest_version").and_then(Value::as_i64);
    if version != Some(MANIFEST_VERSION) {
        return Err(format!(
            "ops manifest: manifest_version {version:?}, want {MANIFEST_VERSION}"
        ));
    }
    let list = v
        .get("ops")
        .and_then(Value::as_array)
        .ok_or("ops manifest: ops is not an array")?;
    let mut out: Vec<Op> = Vec::with_capacity(list.len());
    for entry in list {
        let field = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let op = Op {
            name: field("name"),
            kind: field("kind"),
            effect: field("effect"),
            go: field("go"),
            rust: field("rust"),
            status: field("status"),
            notes: field("notes"),
        };
        let bad = |what: &str, set: &[&str], got: &str| {
            (!set.contains(&got)).then(|| {
                format!(
                    "ops manifest: op {:?}: {what} {got:?} is not one of {set:?}",
                    op.name
                )
            })
        };
        if op.name.is_empty() {
            return Err("ops manifest: an op has no name".into());
        }
        if let Some(e) = bad("kind", &KINDS, &op.kind)
            .or_else(|| bad("effect", &EFFECTS, &op.effect))
            .or_else(|| bad("status", &STATUSES, &op.status))
        {
            return Err(e);
        }
        if op.go.is_empty() || op.rust.is_empty() {
            return Err(format!("ops manifest: op {:?} lacks go or rust", op.name));
        }
        if out.iter().any(|o| o.name == op.name) {
            return Err(format!("ops manifest: op {:?} is listed twice", op.name));
        }
        out.push(op);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_manifest_is_valid() {
        let ops = manifest().expect("valid manifest");
        assert!(ops.len() >= 25, "{} ops", ops.len());
    }

    #[test]
    fn hub_commands_match_what_the_module_answers() {
        let mut listed: Vec<String> = manifest()
            .expect("manifest")
            .into_iter()
            .filter(|o| o.kind == "command")
            .map(|o| o.name)
            .collect();
        listed.sort();
        let mut answered: Vec<String> = COMMAND_KINDS.iter().map(|k| (*k).to_owned()).collect();
        answered.sort();
        assert_eq!(listed, answered);
    }

    #[test]
    fn every_go_agent_flag_and_endpoint_has_an_op() {
        // The Go agent's flags (cmd/agent/main.go) and hub endpoints (client.go, relay.go).
        let ops = manifest().expect("manifest");
        let covered = |needle: &str| ops.iter().any(|o| o.go.contains(needle));
        for needle in [
            "-selftest",
            "-once",
            "-enroll",
            "-selfcheck",
            "-sql-prompt",
            "-collect-from",
            "GET /config",
            "POST /invoices:push",
            "POST /trn-types",
            "POST /poll",
            "POST /writeback:ack",
            "POST /heartbeat",
            "/relay/next",
            "/relay/{id}/result",
            "POST /diagnostics",
            "/update/manifest",
            "no-update",
            "switch_dl.go",
        ] {
            assert!(covered(needle), "no op names {needle}");
        }
    }

    #[test]
    fn a_malformed_manifest_is_refused() {
        assert!(parse("{}").is_err());
        let one = |extra: &str| {
            format!(
                r#"{{"manifest_version":1,"ops":[{{"name":"a","kind":"loop","effect":"none","go":"x","rust":"y","status":"parity"{extra}}}]}}"#
            )
        };
        assert!(parse(&one("")).is_ok());
        assert!(parse(&one("").replace("\"loop\"", "\"cron\"")).is_err());
        assert!(parse(&one("").replace("\"parity\"", "\"same\"")).is_err());
        let entry =
            r#"{"name":"a","kind":"loop","effect":"none","go":"x","rust":"y","status":"parity"}"#;
        let twice = format!(r#"{{"manifest_version":1,"ops":[{entry},{entry}]}}"#);
        assert!(parse(&twice).is_err());
    }
}
