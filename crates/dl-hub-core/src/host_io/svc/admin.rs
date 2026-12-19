//! Admin and diagnostics services (RT-3590 slice 20): services/admin.ts `createEnrollCode`, `revoke`,
//! `enqueueCommand` and the open-request gate of services/diagnostics.ts, over the same repo ops in the same
//! order. Ids, hashes, expiry times and `now` arrive as arguments (the host draws and hashes the random parts).

use super::super::{Arg, Step};
use super::{Ctx, Json, Stop, http, parsed, s, text};

/// At most this many bundles per agent in `WINDOW_SECONDS` (services/diagnostics.ts).
const MAX_PER_WINDOW: f64 = 4.0;
const WINDOW_SECONDS: f64 = 3600.0;

/// `adminCreateCode(tenant, site, id, hash, expires, config|null, minted_by|null, now)`.
pub(super) fn create_code(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (tenant, site) = (text(a[0]), text(a[1]));
    if c.op("getTenant", &[s(tenant)])? == "null" {
        return Err(http(404, "tenant_not_found"));
    }
    c.op("ensureSite", &[s(tenant), s(site), a[7]])?;
    c.op(
        "insertCode",
        &[a[2], a[3], s(tenant), s(site), a[7], a[4], a[5], a[6]],
    )?;
    Ok(String::new())
}

/// `adminRevoke(agent, now)`.
pub(super) fn revoke(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    if c.op("getAgent", &[s(agent)])? == "null" {
        return Err(http(404, "agent_not_found"));
    }
    c.op("revokeAgent", &[s(agent), a[1]])?;
    Ok(String::new())
}

/// `adminEnqueue(id, agent, kind, module|null, args, now, expires, secret|null)`.
pub(super) fn enqueue(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[1]);
    let row = c.op("getAgent", &[s(agent)])?;
    match parsed("adminEnqueue", &row)? {
        Json::Null => return Err(http(404, "agent_not_found")),
        r if !matches!(r.get("revoked_at"), Some(Json::Null) | None) => {
            return Err(http(409, "agent_revoked"));
        }
        _ => {}
    }
    c.op(
        "insertCommand",
        &[a[0], s(agent), a[2], a[3], a[4], a[5], a[6], a[7]],
    )?;
    Ok(String::new())
}

/// A command id the gate accepts: 1 to 64 of `[A-Za-z0-9._-]`.
fn command_id_ok(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `diagGate(agent, command|null, now)`: answers the command id when it is an open `collect_diagnostics` request.
pub(super) fn diag_gate(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    let id = match a[1] {
        Arg::S(v) if !v.is_empty() => v,
        _ => return Err(http(400, "command_id_required")),
    };
    if !command_id_ok(id) {
        return Err(http(400, "bad_command_id"));
    }
    let row = parsed("diagGate", &c.op("agentCommand", &[s(id), s(agent)])?)?;
    let open = matches!(row.get("kind"), Some(Json::Str(k)) if k == "collect_diagnostics")
        && matches!(row.get("delivered_at"), Some(Json::Num(_)))
        && matches!(row.get("result_at"), Some(Json::Null) | None);
    if !open {
        return Err(http(409, "no_open_diagnostics_command"));
    }
    if c.op("diagnosticsForCommand", &[s(id)])? == "1" {
        return Err(http(409, "diagnostics_already_uploaded"));
    }
    let since = crate::js::js_to_number(text(a[2])) - WINDOW_SECONDS + 1.0;
    let since = crate::js::js_num_str(since);
    let recent = c.op("countDiagnosticsSince", &[s(agent), s(&since)])?;
    if crate::js::js_to_number(&recent) >= MAX_PER_WINDOW {
        return Err(Step::Fail(format!(
            "http:429:diagnostics_rate_limited:{{\"max\":{},\"window_seconds\":{}}}",
            MAX_PER_WINDOW as u32, WINDOW_SECONDS as u32
        )));
    }
    Ok(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::super::{Arg, Step, step_args};
    use super::command_id_ok;

    fn run(name: &str, args: &[Arg<'_>], results: &[&str]) -> String {
        match step_args(name, args, results).expect("op") {
            Step::Need(s) | Step::Batch(s) => format!(
                "N {}",
                s[0].sql
                    .split_whitespace()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Step::Done(r) => format!("D {r}"),
            Step::Fail(m) => format!("E {m}"),
        }
    }

    #[test]
    fn command_ids() {
        assert!(command_id_ok("c-._1"));
        assert!(command_id_ok(&"a".repeat(64)));
        assert!(!command_id_ok(&"a".repeat(65)));
        assert!(!command_id_ok("bad id!"));
        assert!(!command_id_ok(""));
    }

    #[test]
    fn gate_answers_the_command_or_the_first_refusal() {
        let a = [Arg::S("a1"), Arg::S("c1"), Arg::S("10000")];
        let open = "{\"kind\":\"collect_diagnostics\",\"delivered_at\":5,\"result_at\":null}";
        assert_eq!(run("diagGate", &a, &[]), "N SELECT * FROM");
        assert_eq!(
            run("diagGate", &a, &["null"]),
            "E http:409:no_open_diagnostics_command"
        );
        assert_eq!(
            run("diagGate", &a, &[open, "{\"id\":\"d\"}"]),
            "E http:409:diagnostics_already_uploaded"
        );
        assert_eq!(run("diagGate", &a, &[open, "null", "{\"n\":3}"]), "D c1");
        assert_eq!(
            run("diagGate", &a, &[open, "null", "{\"n\":4}"]),
            "E http:429:diagnostics_rate_limited:{\"max\":4,\"window_seconds\":3600}"
        );
        let none = [Arg::S("a1"), Arg::Null, Arg::S("1")];
        assert_eq!(
            run("diagGate", &none, &[]),
            "E http:400:command_id_required"
        );
    }

    #[test]
    fn enqueue_refuses_unknown_and_revoked_agents() {
        let a = [
            Arg::S("m1"),
            Arg::S("a3"),
            Arg::S("restart"),
            Arg::Null,
            Arg::S("{}"),
            Arg::S("1"),
            Arg::S("2"),
            Arg::Null,
        ];
        assert_eq!(
            run("adminEnqueue", &a, &["null"]),
            "E http:404:agent_not_found"
        );
        assert_eq!(
            run("adminEnqueue", &a, &["{\"revoked_at\":50}"]),
            "E http:409:agent_revoked"
        );
        assert_eq!(
            run("adminEnqueue", &a, &["{\"revoked_at\":null}"]),
            "N INSERT INTO commands"
        );
    }
}
