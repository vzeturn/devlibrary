//! Services over several repo ops (RT-3590 slice 18): each is plain sequential code that asks the repo ops it
//! used to call from TypeScript, in the same order with the same statements. A service replays from its first
//! step like every op: `Ctx::op` answers a repo op's result when the host already ran it, else ends the replay
//! with that op's `Need`. Time and ids arrive as arguments. An error the route maps to an HTTP status travels as
//! `http:<status>:<code>` and the host throws an `HttpError` from it.

use super::{Arg, Step, drive, json_str};
use crate::json::{self, Json};

mod admin;
mod attach;
mod launcher;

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
        "patchConfig" => 3,
        "launcherVerb" => 5,
        "launcherDefault" => 3,
        "launcherAdopt" => 3,
        "launcherView" => 2,
        "storeTestRun" => 3,
        "testRunsView" => 2,
        "removeRequirement" => 1,
        "surveyOf" => 1,
        "selftestView" => 1,
        "adminCreateCode" => 8,
        "adminRevoke" => 2,
        "adminEnqueue" => 8,
        "diagGate" => 3,
        "remoteAttach" | "remoteDetach" | "afterAttach" => 4,
        "attachPrepare" => 3,
        "attachCommit" => 7,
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
        "patchConfig" => patch_config(&mut c, args),
        "launcherVerb" => launcher::verb(&mut c, args),
        "launcherDefault" => launcher::fleet_default(&mut c, args),
        "launcherAdopt" => launcher::adopt(&mut c, args),
        "launcherView" => launcher::view(&mut c, args),
        "storeTestRun" => store_test_run(&mut c, args),
        "testRunsView" => test_runs_view(&mut c, args),
        "removeRequirement" => remove_requirement(&mut c, args),
        "surveyOf" => survey_of(&mut c, args),
        "selftestView" => selftest_view(&mut c, args),
        "adminCreateCode" => admin::create_code(&mut c, args),
        "adminRevoke" => admin::revoke(&mut c, args),
        "adminEnqueue" => admin::enqueue(&mut c, args),
        "diagGate" => admin::diag_gate(&mut c, args),
        "remoteAttach" => attach::remote_attach(&mut c, args),
        "remoteDetach" => attach::remote_detach(&mut c, args),
        "afterAttach" => attach::after_attach(&mut c, args),
        "attachPrepare" => attach::prepare(&mut c, args),
        "attachCommit" => attach::commit(&mut c, args),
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

/// The config an agent has before any was stored (services/config.ts `DEFAULT_CONFIG` body).
const DEFAULT_CONFIG_BODY: &str = "{\"modules\":{},\"log_level\":\"info\"}";

/// RT-3936 `patchConfig(agent, patch, now)`: the agent must exist; the stored body (the default when none) takes
/// `patch` as an RFC 7386 merge patch (objects merge key by key, other values replace, `null` removes a key),
/// is stored and its new version answered. The store is a compare-and-set on the version that was read; a lost
/// race re-reads and merges again, up to 3 attempts, then answers 409 `config_conflict`.
fn patch_config(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    let Json::Obj(patch) = parsed("patchConfig", text(a[1]))? else {
        return Err(bad("patchConfig", "patch is not an object"));
    };
    if c.op("getAgent", &[s(agent)])? == "null" {
        return Err(http(404, "agent_not_found"));
    }
    patch_body(c, agent, patch, a[2])
}

/// The merge of `patch_config` for an agent known to exist; answers the new config version.
fn patch_body(
    c: &mut Ctx<'_>,
    agent: &str,
    patch: Vec<(String, Json)>,
    now: Arg<'_>,
) -> Result<String, Stop> {
    for _ in 0..3 {
        let row = c.op("getConfig", &[s(agent)])?;
        let (mut body, read) = match parsed("patchConfig", &row)? {
            Json::Null => (parsed("patchConfig", DEFAULT_CONFIG_BODY)?, 0.0),
            r => match (r.get("body"), num_at(&r, &["version"])) {
                (Some(Json::Str(t)), Some(v)) => (parsed("patchConfig", t)?, v),
                _ => return Err(bad("patchConfig", "stored config without body or version")),
            },
        };
        if !matches!(body, Json::Obj(_)) {
            return Err(bad("patchConfig", "stored config body is not an object"));
        }
        merge_patch(&mut body, patch.clone());
        let mut out = String::new();
        put(&body, &mut out);
        let version = c.op(
            "putConfigIf",
            &[s(agent), s(&out), now, s(&crate::js::js_num_str(read))],
        )?;
        if version != "0" {
            return Ok(version);
        }
    }
    Err(http(409, "config_conflict"))
}

/// RFC 7386 on an object target: `null` removes, an object merges into an object (or into `{}`), else replaces.
fn merge_patch(target: &mut Json, patch: Vec<(String, Json)>) {
    let Json::Obj(kv) = target else { return };
    for (k, v) in patch {
        let at = kv.iter().position(|(n, _)| *n == k);
        match (v, at) {
            (Json::Null, Some(i)) => {
                kv.remove(i);
            }
            (Json::Null, None) => {}
            (Json::Obj(p), Some(i)) => {
                if !matches!(kv[i].1, Json::Obj(_)) {
                    kv[i].1 = Json::Obj(Vec::new());
                }
                merge_patch(&mut kv[i].1, p);
            }
            (Json::Obj(p), None) => {
                let mut fresh = Json::Obj(Vec::new());
                merge_patch(&mut fresh, p);
                kv.push((k, fresh));
            }
            (v, Some(i)) => kv[i].1 = v,
            (v, None) => kv.push((k, v)),
        }
    }
}

/// JSON.stringify of a parsed value (numbers as JS prints them).
fn put(j: &Json, out: &mut String) {
    match j {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Num(n) => out.push_str(&crate::js::js_num_str(*n)),
        Json::Str(v) => json_str(v, out),
        Json::Arr(v) => {
            out.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                put(x, out);
            }
            out.push(']');
        }
        Json::Obj(kv) => {
            out.push('{');
            for (i, (k, x)) in kv.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                json_str(k, out);
                out.push(':');
                put(x, out);
            }
            out.push('}');
        }
    }
}

fn bad(name: &str, what: &str) -> Stop {
    Step::Fail(format!("io op {name}: {what}"))
}

fn parsed(name: &str, t: &str) -> Result<Json, Stop> {
    json::parse(t).ok_or_else(|| bad(name, "malformed JSON"))
}

/// `key` of a row as the JSON of its value (`null` when absent).
fn put_field(row: &Json, key: &str, out: &mut String) {
    put(row.get(key).unwrap_or(&Json::Null), out);
}

/// A numeric field's count, `None` unless it is a number.
fn num_at(j: &Json, path: &[&str]) -> Option<f64> {
    let mut cur = j;
    for k in path {
        cur = cur.get(k)?;
    }
    match cur {
        Json::Num(n) => Some(*n),
        _ => None,
    }
}

/// services/testRuns.ts `storeTestRun`: `a[1]` is the JSON of the validated body, stored as given.
fn store_test_run(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (suite, raw) = (text(a[0]), text(a[1]));
    let body = parsed("storeTestRun", raw)?;
    let pass = num_at(&body, &["tests", "failed"]) == Some(0.0)
        && num_at(&body, &["files", "failed"]) == Some(0.0)
        && body.get("typecheck") != Some(&Json::Str("fail".into()));
    let commit = match body.get("commit") {
        Some(Json::Str(v)) => v.as_str(),
        _ => return Err(bad("storeTestRun", "body without commit")),
    };
    let ran_at = crate::js::js_num_str(num_at(&body, &["ran_at"]).unwrap_or(f64::NAN));
    let id = c.op(
        "insertTestRun",
        &[
            s(suite),
            s(commit),
            s(&ran_at),
            a[2],
            s(if pass { "1" } else { "0" }),
            s(raw),
        ],
    )?;
    Ok(format!("{{\"id\":{id},\"ok\":{pass}}}"))
}

/// `testRunsView`: each stored body with the row's id, suite, ok and received_at after it.
fn test_runs_view(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let rows = parsed("testRunsView", &c.op("listTestRuns", &[a[0], a[1]])?)?;
    let Json::Arr(rows) = rows else {
        return Err(bad("testRunsView", "rows are not a list"));
    };
    let mut out = String::from("[");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let Some(Json::Str(raw)) = row.get("body") else {
            return Err(bad("testRunsView", "row without body"));
        };
        let Json::Obj(mut body) = parsed("testRunsView", raw)? else {
            return Err(bad("testRunsView", "body is not an object"));
        };
        let ok = Json::Bool(row.get("ok") == Some(&Json::Num(1.0)));
        for (k, v) in [
            ("id", row.get("id")),
            ("suite", row.get("suite")),
            ("ok", Some(&ok)),
            ("received_at", row.get("received_at")),
        ] {
            let v = v.cloned().unwrap_or(Json::Null);
            match body.iter_mut().find(|(bk, _)| bk == k) {
                Some(slot) => slot.1 = v,
                None => body.push((k.to_string(), v)),
            }
        }
        put(&Json::Obj(body), &mut out);
    }
    out.push(']');
    Ok(out)
}

/// services/sites.ts `removeRequirement`.
fn remove_requirement(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    if c.op("deleteRequirement", &[s(text(a[0]))])? != "1" {
        return Err(http(404, "no_site_requirement"));
    }
    Ok(String::new())
}

/// `surveyOf`: the stored survey document as parsed JSON.
fn survey_of(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let row = parsed("surveyOf", &c.op("getSurvey", &[s(text(a[0]))])?)?;
    if row == Json::Null {
        return Err(http(404, "no_survey"));
    }
    let Some(Json::Str(raw)) = row.get("body") else {
        return Err(bad("surveyOf", "row without body"));
    };
    let mut out = String::from("{\"received_at\":");
    put_field(&row, "received_at", &mut out);
    out.push_str(",\"survey\":");
    put(&parsed("surveyOf", raw)?, &mut out);
    out.push('}');
    Ok(out)
}

/// services/selftest.ts `runView`: the run's columns with its summary parsed.
fn run_view(name: &str, row: &Json, out: &mut String) -> Result<(), Stop> {
    let Some(Json::Str(summary)) = row.get("summary_json") else {
        return Err(bad(name, "run without summary"));
    };
    out.push('{');
    for k in [
        "id",
        "run_id",
        "trigger",
        "started_at",
        "finished_at",
        "agent_version",
        "received_at",
    ] {
        json_str(k, out);
        out.push(':');
        put_field(row, k, out);
        out.push(',');
    }
    out.push_str("\"summary\":");
    put(&parsed(name, summary)?, out);
    Ok(())
}

/// `selftestView`: the agent must exist; its latest run with the checks, and every kept run's summary.
fn selftest_view(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    if c.op("getAgent", &[s(agent)])? == "null" {
        return Err(http(404, "agent_not_found"));
    }
    let latest = parsed("selftestView", &c.op("latestSelftest", &[s(agent)])?)?;
    let Json::Arr(history) = parsed("selftestView", &c.op("selftestHistory", &[s(agent)])?)? else {
        return Err(bad("selftestView", "history is not a list"));
    };
    let mut out = String::from("{\"agent_id\":");
    json_str(agent, &mut out);
    out.push_str(",\"latest\":");
    if latest == Json::Null {
        out.push_str("null");
    } else {
        run_view("selftestView", &latest, &mut out)?;
        let Some(Json::Str(checks)) = latest.get("checks_json") else {
            return Err(bad("selftestView", "run without checks"));
        };
        out.push_str(",\"checks\":");
        put(&parsed("selftestView", checks)?, &mut out);
        out.push('}');
    }
    out.push_str(",\"history\":[");
    for (i, r) in history.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        run_view("selftestView", r, &mut out)?;
        out.push('}');
    }
    out.push_str("]}");
    Ok(out)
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
    use super::super::{Mode, Param, Step, step};
    use super::{merge_patch, put};
    use crate::json::{self, Json};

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
    fn patch_config_merges_into_the_stored_body_and_bumps_the_version() {
        let a = [
            "a",
            "{\"launcher\":{\"payload_updates\":true},\"log_level\":null}",
            "9",
        ];
        assert_eq!(next("patchConfig", &a, &[]), "N SELECT * FROM agents");
        assert_eq!(
            next("patchConfig", &a, &["null"]),
            "E http:404:agent_not_found"
        );
        assert_eq!(next("patchConfig", &a, &["{}"]), "N SELECT * FROM configs");
        // stored body: keys kept, nested object merged, null removes, version comes from the upsert.
        let row = "{\"agent_id\":\"a\",\"version\":3,\"body\":\"{\\\"log_level\\\":\\\"info\\\",\\\"modules\\\":{\\\"m\\\":{\\\"enabled\\\":true}},\\\"launcher\\\":{\\\"content_updates\\\":false}}\"}";
        match step("patchConfig", &a, &["{}", row]).expect("op") {
            Step::Need(s) => {
                assert!(s[0].sql.starts_with("INSERT INTO configs"));
                assert_eq!(
                    s[0].params[1],
                    Param::Text(
                        "{\"modules\":{\"m\":{\"enabled\":true}},\"launcher\":{\"content_updates\":false,\"payload_updates\":true}}"
                            .to_string()
                    )
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            next("patchConfig", &a, &["{}", row, "{\"version\":4}"]),
            "D 4"
        );
        // no stored config: the default body is the base (version 0 -> 1).
        assert_eq!(
            next("patchConfig", &a, &["{}", "null", "{\"version\":1}"]),
            "D 1"
        );
        assert_eq!(
            next("patchConfig", &["a", "[1]", "9"], &[]),
            "E io op patchConfig: patch is not an object"
        );
        assert_eq!(
            next("patchConfig", &["a", "{", "9"], &[]),
            "E io op patchConfig: malformed JSON"
        );
    }

    #[test]
    fn merge_patch_follows_rfc_7386() {
        let mut t = json::parse("{\"a\":1,\"b\":{\"c\":2,\"d\":3},\"e\":[1]}").unwrap();
        let Json::Obj(p) = json::parse(
            "{\"a\":null,\"b\":{\"c\":9,\"x\":{\"y\":null}},\"e\":{\"z\":1},\"f\":true}",
        )
        .unwrap() else {
            unreachable!()
        };
        merge_patch(&mut t, p);
        let mut out = String::new();
        put(&t, &mut out);
        assert_eq!(
            out,
            "{\"b\":{\"c\":9,\"d\":3,\"x\":{}},\"e\":{\"z\":1},\"f\":true}"
        );
    }

    #[test]
    fn json_services_shape_their_answers() {
        assert_eq!(
            next("removeRequirement", &["p"], &["0"]),
            "E http:404:no_site_requirement"
        );
        assert_eq!(next("removeRequirement", &["p"], &["1"]), "D ");
        assert_eq!(next("surveyOf", &["a"], &["null"]), "E http:404:no_survey");
        assert_eq!(
            next(
                "surveyOf",
                &["a"],
                &["{\"received_at\":5,\"body\":\"{\\\"n\\\":[1,2.5,null]}\"}"]
            ),
            "D {\"received_at\":5,\"survey\":{\"n\":[1,2.5,null]}}"
        );
        let run = "{\"suite\":\"u\",\"id\":7,\"ok\":0,\"received_at\":9,\"body\":\"{\\\"commit\\\":\\\"abc1234\\\"}\"}";
        assert_eq!(
            next("testRunsView", &["u", "5"], &[&format!("[{run}]")]),
            "D [{\"commit\":\"abc1234\",\"id\":7,\"suite\":\"u\",\"ok\":false,\"received_at\":9}]"
        );
        let body = "{\"commit\":\"abc1234\",\"ran_at\":3,\"typecheck\":\"fail\",\"files\":{\"failed\":0},\"tests\":{\"failed\":0}}";
        assert_eq!(
            next("storeTestRun", &["u", body, "9"], &["{\"id\":4}", "0"]),
            "D {\"id\":4,\"ok\":false}"
        );
        assert_eq!(
            next("selftestView", &["a"], &["null"]),
            "E http:404:agent_not_found"
        );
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
