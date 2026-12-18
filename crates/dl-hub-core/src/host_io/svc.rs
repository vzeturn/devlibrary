//! Services over several repo ops (RT-3590 slice 18): each is plain sequential code that asks the repo ops it
//! used to call from TypeScript, in the same order with the same statements. A service replays from its first
//! step like every op: `Ctx::op` answers a repo op's result when the host already ran it, else ends the replay
//! with that op's `Need`. Time and ids arrive as arguments. An error the route maps to an HTTP status travels as
//! `http:<status>:<code>` and the host throws an `HttpError` from it.

use super::{drive, json_str, Arg, Step};

/// What a service function ends with when it cannot finish on this replay: a `Need` or a failure.
type Stop = Step;

struct Ctx<'a> {
    results: &'a [&'a str],
    pos: usize,
}

impl Ctx<'_> {
    /// The answer of repo op `name` (its statements run on the host at the first replay that lacks their results).
    fn op(&mut self, name: &str, args: &[Arg<'_>]) -> Result<String, Stop> {
        match drive(name, args, &self.results[self.pos..]) {
            Some((Step::Done(r), used)) => {
                self.pos += used;
                Ok(r)
            }
            Some((s, _)) => Err(s),
            None => Err(Step::Fail(format!("io op {name}: unknown repo op"))),
        }
    }
}

fn http(status: u16, code: &str) -> Stop {
    Step::Fail(format!("http:{status}:{code}"))
}

fn s(x: &str) -> Arg<'_> {
    Arg::S(x)
}

fn text<'a>(a: Arg<'a>) -> &'a str {
    super::arg_str(a)
}

/// `x ?? '*'` of the holds service.
fn or_any<'a>(a: Arg<'a>) -> &'a str {
    match a {
        Arg::S(v) => v,
        Arg::Null => "*",
    }
}

fn null_or(out: &mut String, a: Arg<'_>) {
    match a {
        Arg::S(v) => json_str(v, out),
        Arg::Null => out.push_str("null"),
    }
}

/// Service ops by name and their argument count; `None` when `name` is not a service.
fn arity(name: &str) -> Option<usize> {
    Some(match name {
        "pauseRelease" => 4,
        "resumeRelease" => 2,
        "holdTenant" => 5,
        "releaseHold" => 3,
        "setConfig" => 3,
        _ => return None,
    })
}

pub(super) fn step(name: &str, args: &[Arg<'_>], results: &[&str]) -> Option<Step> {
    let n = arity(name)?;
    if args.len() < n {
        return Some(Step::Fail(format!(
            "io op {name}: short argument list ({} given)",
            args.len()
        )));
    }
    let mut c = Ctx { results, pos: 0 };
    let out = match name {
        "pauseRelease" => pause_release(&mut c, args),
        "resumeRelease" => resume_release(&mut c, args),
        "holdTenant" => hold_tenant(&mut c, args),
        "setConfig" => set_config(&mut c, args),
        _ => release_hold(&mut c, args),
    };
    Some(match out {
        Ok(r) => Step::Done(r),
        Err(stop) => stop,
    })
}

/// services/holds.ts `pauseRelease`: the release must exist (canary, else stable); answers the stored pause row.
fn pause_release(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (product, version) = (text(a[0]), text(a[1]));
    if c.op("getRelease", &[s(product), s(version), s("canary")])? == "null"
        && c.op("getRelease", &[s(product), s(version), s("stable")])? == "null"
    {
        return Err(http(404, "release_not_found"));
    }
    c.op("addPause", &[s(product), s(version), a[2], a[3]])?;
    c.op("getPause", &[s(product), s(version)])
}

/// `resumeRelease`: drops the pause, then the release's verdicts.
fn resume_release(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (product, version) = (text(a[0]), text(a[1]));
    if c.op("removePause", &[s(product), s(version)])? != "1" {
        return Err(http(404, "release_not_paused"));
    }
    c.op("clearWatch", &[s(product), s(version)])?;
    Ok(String::new())
}

/// `holdTenant`: answers the hold as requested (`created_at` is the call's `now`, also when the row existed).
fn hold_tenant(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let tenant = text(a[0]);
    if c.op("getTenant", &[s(tenant)])? == "null" {
        return Err(http(404, "tenant_not_found"));
    }
    let (site, product) = (or_any(a[1]), or_any(a[2]));
    c.op("addHold", &[s(tenant), s(site), s(product), a[3], a[4]])?;
    let mut out = String::from("{\"tenant_id\":");
    json_str(tenant, &mut out);
    out.push_str(",\"site_id\":");
    json_str(site, &mut out);
    out.push_str(",\"product\":");
    json_str(product, &mut out);
    out.push_str(",\"reason\":");
    null_or(&mut out, a[3]);
    out.push_str(",\"created_at\":");
    out.push_str(&crate::js::js_num_str(crate::js::js_to_number(text(a[4]))));
    out.push('}');
    Ok(out)
}

/// services/config.ts `setConfig`: the agent must exist; answers the stored config version.
fn set_config(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    if c.op("getAgent", &[s(agent)])? == "null" {
        return Err(http(404, "agent_not_found"));
    }
    c.op("putConfig", &[s(agent), a[1], a[2]])
}

/// `releaseHold`.
fn release_hold(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    if c.op(
        "removeHold",
        &[s(text(a[0])), s(or_any(a[1])), s(or_any(a[2]))],
    )? != "1"
    {
        return Err(http(404, "hold_not_found"));
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::super::{step, Mode, Step};

    /// The first statement SQL prefix of a `Need`, or the final answer.
    fn next(name: &str, args: &[&str], results: &[&str]) -> String {
        match step(name, args, results).expect("op") {
            Step::Need(s) | Step::Batch(s) => {
                assert_eq!(s.len(), 1);
                assert!(matches!(s[0].mode, Mode::First | Mode::Run | Mode::All));
                format!(
                    "N {}",
                    s[0].sql
                        .split_whitespace()
                        .take(4)
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
            Step::Done(r) => format!("D {r}"),
            Step::Fail(m) => format!("E {m}"),
        }
    }

    #[test]
    fn pause_release_walks_canary_stable_then_pauses() {
        let a = ["dl-agent", "1.0.0", "r", "100"];
        assert_eq!(next("pauseRelease", &a, &[]), "N SELECT * FROM releases");
        assert_eq!(
            next("pauseRelease", &a, &["null"]),
            "N SELECT * FROM releases"
        );
        assert_eq!(
            next("pauseRelease", &a, &["null", "null"]),
            "E http:404:release_not_found"
        );
        assert_eq!(
            next("pauseRelease", &a, &["{}"]),
            "N INSERT INTO release_pauses (product,"
        );
        assert_eq!(
            next("pauseRelease", &a, &["{}", "1"]),
            "N SELECT * FROM release_pauses"
        );
        assert_eq!(
            next("pauseRelease", &a, &["null", "{}", "1", "{\"a\":1}"]),
            "D {\"a\":1}"
        );
    }

    #[test]
    fn resume_and_release_hold_fail_with_their_codes() {
        assert_eq!(
            next("resumeRelease", &["p", "v"], &["0"]),
            "E http:404:release_not_paused"
        );
        assert_eq!(
            next("resumeRelease", &["p", "v"], &["1"]),
            "N DELETE FROM release_watch WHERE"
        );
        assert_eq!(next("resumeRelease", &["p", "v"], &["1", "0"]), "D ");
        assert_eq!(
            next("releaseHold", &["t", "s", "p"], &["0"]),
            "E http:404:hold_not_found"
        );
        assert_eq!(next("releaseHold", &["t", "s", "p"], &["1"]), "D ");
        assert_eq!(
            next("releaseHold", &["t"], &[]),
            "E io op releaseHold: short argument list (1 given)"
        );
    }

    #[test]
    fn set_config_needs_the_agent_then_answers_the_version() {
        let a = ["a1", "{}", "5"];
        assert_eq!(next("setConfig", &a, &[]), "N SELECT * FROM agents");
        assert_eq!(
            next("setConfig", &a, &["null"]),
            "E http:404:agent_not_found"
        );
        assert_eq!(
            next("setConfig", &a, &["{}"]),
            "N INSERT INTO configs (agent_id,"
        );
        assert_eq!(next("setConfig", &a, &["{}", "{\"version\":4}"]), "D 4");
    }

    #[test]
    fn hold_tenant_answers_the_requested_row_with_now() {
        let a = ["t1", "", "", "q", "900"];
        assert_eq!(
            next("holdTenant", &a, &["null"]),
            "E http:404:tenant_not_found"
        );
        assert_eq!(
            next("holdTenant", &a, &["{}"]),
            "N INSERT INTO tenant_holds (tenant_id,"
        );
        assert_eq!(
            next("holdTenant", &a, &["{}", "1"]),
            "D {\"tenant_id\":\"t1\",\"site_id\":\"\",\"product\":\"\",\"reason\":\"q\",\"created_at\":900}"
        );
    }
}
