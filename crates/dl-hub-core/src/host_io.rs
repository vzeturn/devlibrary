//! Host-IO for D1 (RT-3590 slice 15, ADR 0021): the wasm is synchronous and D1 is async, so an IO-bound
//! operation is a resumable step function. [`step`] runs it over the results gathered so far and answers
//! either `Need` (statements the host must run on D1) or `Done` (the final answer). The host runs the
//! statements, appends one result text per statement and calls again; the operation is deterministic, so it
//! replays from its first step (no state lives in wasm between calls). One generic trampoline in
//! `src/wasm/hubIo.ts` serves every op.
//!
//! Wire answer: `D\n<response>`, `E\n<error message>` or `N\n<json array of {"m":mode,"s":sql,"p":[params]}>`.
//! Result text per statement: `first` is the row as JSON or `null`, `all` the rows as a JSON array, `run` the changed-row count.
//! `B\n<json array>` is the same as `N` but the host must call `db.batch` even for none or one statement (an empty batch
//! answers one empty result text). Every argument travels tagged: `s<text>` is a string (also the empty one or a lone NUL), `z` is SQL NULL; a short argument list is an error.
//! The slice 16 tables live in `host_io/repo16.rs`.

mod enroll_codes;
mod install_reports;
mod product_links;
mod releases;
mod repo16;
mod repo17;
mod reports;
mod sites;
mod svc;
mod watch;

use std::borrow::Cow;

/// How the host executes a statement on D1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// `.first()`: one row or null.
    First,
    /// `.all()`: every row.
    All,
    /// `.run()`: no rows wanted.
    Run,
}

/// A bound parameter.
#[derive(Clone, Debug, PartialEq)]
pub enum Param {
    /// Text.
    Text(String),
    /// A number, passed as the host's `String(n)` text (finite).
    Num(String),
    /// SQL NULL.
    Null,
}

/// One statement. Several in one `Need` run as a D1 batch.
#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    /// Execution mode.
    pub mode: Mode,
    /// SQL text, byte-identical to the TS it replaces.
    pub sql: Cow<'static, str>,
    /// Bound parameters in `?n` order.
    pub params: Vec<Param>,
}

/// One step of an operation.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// The host must run these and call again with their results appended.
    Need(Vec<Stmt>),
    /// Like `Need`, but always through `db.batch`, also for none or one statement.
    Batch(Vec<Stmt>),
    /// The final answer.
    Done(String),
    /// The op's error; the host throws it.
    Fail(String),
}

const IS_ADOPTED: &str = "SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1";
const ADOPT: &str = "INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at) VALUES (?1, ?2, ?3) ON CONFLICT (agent_id) DO NOTHING";
const GET_CONFIG: &str = "SELECT * FROM configs WHERE agent_id = ?1";
const PUT_CONFIG: &str =
    "INSERT INTO configs (agent_id, version, body, updated_at) VALUES (?1, 1, ?2, ?3)
       ON CONFLICT (agent_id) DO UPDATE SET version = configs.version + 1, body = excluded.body,
         updated_at = excluded.updated_at
       RETURNING version";
/// Compare-and-set of `PUT_CONFIG` (RT-3936): the update half only applies while the stored version is `?4`
/// (0 when none was read); a lost race answers no row.
const PUT_CONFIG_IF: &str =
    "INSERT INTO configs (agent_id, version, body, updated_at) VALUES (?1, 1, ?2, ?3)
       ON CONFLICT (agent_id) DO UPDATE SET version = configs.version + 1, body = excluded.body,
         updated_at = excluded.updated_at
         WHERE configs.version = ?4
       RETURNING version";
const UPSERT_TENANT: &str = "INSERT INTO tenants (id, name, demo, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
       ON CONFLICT (id) DO UPDATE SET name = excluded.name, demo = excluded.demo, updated_at = excluded.updated_at";
const GET_TENANT: &str = "SELECT * FROM tenants WHERE id = ?1";
const LIST_TENANTS: &str = "SELECT * FROM tenants ORDER BY id";
const ENSURE_SITE: &str =
    "INSERT INTO sites (tenant_id, id, created_at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING";
const INSERT_TEST_RUN: &str = "INSERT INTO test_runs (suite, commit_sha, ran_at, received_at, ok, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id";
const TRIM_TEST_RUNS: &str = "DELETE FROM test_runs WHERE suite = ?1 AND id NOT IN
           (SELECT id FROM test_runs WHERE suite = ?1 ORDER BY id DESC LIMIT ?2)";
const LIST_TEST_RUNS: &str = "SELECT * FROM test_runs WHERE suite = ?1 ORDER BY id DESC LIMIT ?2";
/// Runs kept per suite (KEEP_TEST_RUNS in repo/testRuns.ts).
const KEEP_TEST_RUNS: f64 = 20.0;
const INSERT_KEY: &str = "INSERT INTO product_keys (id, product, key_hash, label, created_at) VALUES (?1, ?2, ?3, ?4, ?5)";
const FIND_KEY: &str = "SELECT * FROM product_keys WHERE key_hash = ?1 AND revoked_at IS NULL";
const TOUCH_KEY: &str = "UPDATE product_keys SET last_used = ?2 WHERE id = ?1";
const LIST_KEYS: &str = "SELECT id, product, label, created_at, last_used, revoked_at FROM product_keys ORDER BY created_at DESC";
const REVOKE_KEY: &str =
    "UPDATE product_keys SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL";

fn text<'a>(a: impl Into<Arg<'a>>) -> Param {
    match a.into() {
        Arg::S(s) => Param::Text(s.into()),
        Arg::Null => Param::Null,
    }
}

/// A number argument (the host's String(n)); a non-finite one binds as null, like JSON.stringify would send it.
fn num<'a>(a: impl Into<Arg<'a>>) -> Param {
    let Arg::S(s) = a.into() else {
        return Param::Null;
    };
    let v = crate::js::js_to_number(s);
    Param::Num(if v.is_finite() {
        crate::js::js_num_str(v)
    } else {
        "null".into()
    })
}

/// One argument of an op: text, or NULL (typed on the wire, never an in-band sentinel).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arg<'a> {
    /// A string (possibly empty or a lone NUL).
    S(&'a str),
    /// `null` or `undefined`.
    Null,
}

impl<'a> From<&'a String> for Arg<'a> {
    fn from(s: &'a String) -> Self {
        Arg::S(s)
    }
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(s: &'a str) -> Self {
        Arg::S(s)
    }
}

/// A nullable text argument.
fn opt_text<'a>(a: impl Into<Arg<'a>>) -> Param {
    text(a)
}

/// A nullable number argument.
fn opt_num<'a>(a: impl Into<Arg<'a>>) -> Param {
    num(a)
}

/// The argument as text for JS-number conversions (a null reads as the empty text).
fn arg_str<'a>(a: Arg<'a>) -> &'a str {
    match a {
        Arg::S(s) => s,
        Arg::Null => "",
    }
}

fn one(mode: Mode, sql: &'static str, params: Vec<Param>) -> Vec<Stmt> {
    vec![Stmt {
        mode,
        sql: sql.into(),
        params,
    }]
}

/// The statements op `name` asks for in one go (all independent of earlier rows).
fn plan<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Stmt>> {
    Some(match name {
        "isAdopted" => one(Mode::First, IS_ADOPTED, vec![text(a(0))]),
        "adoptAgent" => one(Mode::Run, ADOPT, vec![text(a(0)), text(a(1)), num(a(2))]),
        "getConfig" => one(Mode::First, GET_CONFIG, vec![text(a(0))]),
        "putConfig" => one(
            Mode::First,
            PUT_CONFIG,
            vec![text(a(0)), text(a(1)), num(a(2))],
        ),
        "putConfigIf" => one(
            Mode::First,
            PUT_CONFIG_IF,
            vec![text(a(0)), text(a(1)), num(a(2)), num(a(3))],
        ),
        "upsertTenant" => one(
            Mode::Run,
            UPSERT_TENANT,
            vec![text(a(0)), text(a(1)), num(a(2)), num(a(3))],
        ),
        "getTenant" => one(Mode::First, GET_TENANT, vec![text(a(0))]),
        "listTenants" => one(Mode::All, LIST_TENANTS, vec![]),
        "ensureSite" => one(
            Mode::Run,
            ENSURE_SITE,
            vec![text(a(0)), text(a(1)), num(a(2))],
        ),
        "insertTestRun" => vec![
            Stmt {
                mode: Mode::First,
                sql: INSERT_TEST_RUN.into(),
                params: vec![
                    text(a(0)),
                    text(a(1)),
                    num(a(2)),
                    num(a(3)),
                    num(a(4)),
                    text(a(5)),
                ],
            },
            Stmt {
                mode: Mode::Run,
                sql: TRIM_TEST_RUNS.into(),
                params: vec![text(a(0)), num("20")],
            },
        ],
        "listTestRuns" => {
            let m = crate::js::js_max(crate::js::js_to_number(arg_str(a(1))), 1.0);
            let limit = if m.is_nan() { m } else { m.min(KEEP_TEST_RUNS) }; // Math.min(NaN, n) is NaN
            one(
                Mode::All,
                LIST_TEST_RUNS,
                vec![text(a(0)), num(&crate::js::js_num_str(limit))],
            )
        }
        "insertProductKey" => one(
            Mode::Run,
            INSERT_KEY,
            vec![text(a(0)), text(a(1)), text(a(2)), text(a(3)), num(a(4))],
        ),
        "findLiveKey" => one(Mode::First, FIND_KEY, vec![text(a(0))]),
        "touchProductKey" => one(Mode::Run, TOUCH_KEY, vec![text(a(0)), num(a(1))]),
        "listProductKeys" => one(Mode::All, LIST_KEYS, vec![]),
        "revokeProductKey" => one(Mode::Run, REVOKE_KEY, vec![text(a(0)), num(a(1))]),
        _ => return None,
    })
}

/// A numeric column of a row JSON text, as JS String(n); None when the row or column is missing or not a number.
fn column_num(row: &str, col: &str) -> Option<String> {
    match crate::json::parse(row)?.get(col)? {
        crate::json::Json::Num(n) => Some(crate::js::js_num_str(*n)),
        _ => None,
    }
}

/// The final answer once every statement of `plan` has a result (`None` Err = the host throws the message).
fn finish(name: &str, results: &[&str]) -> Result<String, &'static str> {
    let r0 = results.first().copied().unwrap_or("");
    match name {
        "isAdopted" => Ok(if r0 == "null" { "0" } else { "1" }.into()),
        "putConfig" => column_num(r0, "version").ok_or("config upsert returned no version"),
        // 0: the stored version moved since it was read
        "putConfigIf" => Ok(column_num(r0, "version").unwrap_or_else(|| "0".into())),
        "insertTestRun" => column_num(r0, "id").ok_or("test_runs insert returned no id"),
        "revokeProductKey" => Ok(if r0 == "1" { "1" } else { "0" }.into()),
        // first/all ops hand the row (or rows) JSON back as is; run ops answer nothing
        "getConfig" | "getTenant" | "findLiveKey" | "listTenants" | "listTestRuns"
        | "listProductKeys" => Ok(r0.into()),
        _ => repo16::finish(name, results)
            .or_else(|| repo17::finish(name, results))
            .or_else(|| sites::finish(name, results))
            .or_else(|| reports::finish(name, results))
            .or_else(|| enroll_codes::finish(name, results))
            .or_else(|| watch::finish(name, results))
            .or_else(|| product_links::finish(name, results))
            .or_else(|| install_reports::finish(name, results))
            .or_else(|| releases::finish(name, results))
            .unwrap_or_else(|| Ok(String::new())),
    }
}

/// `step_args` over plain string arguments (no NULL).
#[cfg(test)]
pub fn step(name: &str, args: &[&str], results: &[&str]) -> Option<Step> {
    let a: Vec<Arg<'_>> = args.iter().map(|s| Arg::S(s)).collect();
    step_args(name, &a, results)
}

/// Runs op `name` over `args` and the `results` of the statements asked so far. An op that reads an argument the
/// caller did not send fails (a short argument list is an error, never a silent default).
pub fn step_args(name: &str, args: &[Arg<'_>], results: &[&str]) -> Option<Step> {
    if let Some(s) = svc::step(name, args, results) {
        return Some(s);
    }
    drive(name, args, results).map(|(s, _)| s)
}

/// One plain op: its step and how many of `results` it consumed (the sum of its stages).
fn drive(name: &str, args: &[Arg<'_>], results: &[&str]) -> Option<(Step, usize)> {
    let short = std::cell::Cell::new(false);
    let a = |i: usize| match args.get(i) {
        Some(x) => *x,
        None => {
            short.set(true);
            Arg::Null
        }
    };
    let stages = match repo16::stages(name, args, &a)
        .or_else(|| repo17::stages(name, &a))
        .or_else(|| sites::stages(name, args, &a))
        .or_else(|| reports::stages(name, args, &a))
        .or_else(|| enroll_codes::stages(name, &a))
        .or_else(|| watch::stages(name, &a))
        .or_else(|| product_links::stages(name, &a))
        .or_else(|| install_reports::stages(name, &a))
        .or_else(|| releases::stages(name, &a))
    {
        Some(s) => s,
        None => vec![plan(name, &a)?],
    };
    if short.get() {
        return Some((
            Step::Fail(format!(
                "io op {name}: short argument list ({} given)",
                args.len()
            )),
            0,
        ));
    }
    let forced = repo16::forced_batch(name) || product_links::forced_batch(name);
    let mut used = 0;
    for stage in stages {
        let need = if forced {
            stage.len().max(1)
        } else {
            stage.len()
        };
        if results.len() < used + need {
            return Some((
                if forced {
                    Step::Batch(stage)
                } else {
                    Step::Need(stage)
                },
                used,
            ));
        }
        used += need;
    }
    let used_results = &results[..used.min(results.len())];
    Some((
        match finish(name, used_results) {
            Ok(r) => Step::Done(r),
            Err(m) => Step::Fail(m.into()),
        },
        used,
    ))
}

fn json_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The wire answer for a step (`` for an unknown op, so the host throws).
pub fn encode(step: Option<Step>) -> String {
    match step {
        None => String::new(),
        Some(Step::Done(r)) => format!("D\n{r}"),
        Some(Step::Fail(m)) => format!("E\n{m}"),
        Some(Step::Need(stmts)) => encode_stmts('N', &stmts),
        Some(Step::Batch(stmts)) => encode_stmts('B', &stmts),
    }
}

fn encode_stmts(tag: char, stmts: &[Stmt]) -> String {
    {
        {
            let mut o = format!("{tag}\n[");
            for (i, s) in stmts.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(match s.mode {
                    Mode::First => "{\"m\":\"first\",\"s\":",
                    Mode::All => "{\"m\":\"all\",\"s\":",
                    Mode::Run => "{\"m\":\"run\",\"s\":",
                });
                json_str(&s.sql, &mut o);
                o.push_str(",\"p\":[");
                for (j, p) in s.params.iter().enumerate() {
                    if j > 0 {
                        o.push(',');
                    }
                    match p {
                        Param::Text(t) => json_str(t, &mut o),
                        Param::Num(n) => o.push_str(n),
                        Param::Null => o.push_str("null"),
                    }
                }
                o.push_str("]}");
            }
            o.push(']');
            o
        }
    }
}

/// Decodes a tagged wire argument: `s<text>` or `z`.
fn decode_arg(s: &str) -> Option<Arg<'_>> {
    match s.as_bytes().first()? {
        b's' => Some(Arg::S(&s[1..])),
        b'z' if s.len() == 1 => Some(Arg::Null),
        _ => None,
    }
}

/// Entry for `dl_call`: args are `name, n, arg1..argn, result1..`; each arg is tagged (`s<text>` or `z` for NULL).
pub fn run(a: &[&str]) -> String {
    let name = a.first().copied().unwrap_or("");
    let n = a.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let rest = a.get(2..).unwrap_or(&[]);
    if n > rest.len() {
        return encode(Some(Step::Fail(format!(
            "io op {name}: short argument list ({} of {n} sent)",
            rest.len()
        ))));
    }
    let (raw, results) = rest.split_at(n);
    let Some(args) = raw
        .iter()
        .map(|s| decode_arg(s))
        .collect::<Option<Vec<_>>>()
    else {
        return encode(Some(Step::Fail(format!("io op {name}: untagged argument"))));
    };
    encode(step_args(name, &args, results))
}

/// Test shim: `run` over plain strings (each argument tagged as a string).
#[cfg(test)]
pub(crate) fn run_plain(a: &[&str]) -> String {
    let n = a.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let tagged: Vec<String> = a
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if i >= 2 && i < 2 + n {
                format!("s{s}")
            } else {
                (*s).to_string()
            }
        })
        .collect();
    run(&tagged.iter().map(String::as_str).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(a: &[&str]) -> String {
        run_plain(a)
    }

    /// A scripted host: answers each statement from `rows` (in order) and counts the statements run.
    fn drive(name: &str, args: &[&str], rows: &[&str]) -> (String, usize, Vec<Stmt>) {
        let mut results: Vec<String> = Vec::new();
        let mut seen = Vec::new();
        loop {
            let r: Vec<&str> = results.iter().map(String::as_str).collect();
            match step(name, args, &r).expect("known op") {
                Step::Done(d) => return (d, results.len(), seen),
                Step::Fail(m) => return (format!("ERR:{m}"), results.len(), seen),
                Step::Need(stmts) | Step::Batch(stmts) => {
                    for s in stmts {
                        results.push(rows[results.len()].to_string());
                        seen.push(s);
                    }
                }
            }
        }
    }

    #[test]
    fn is_adopted_one_query() {
        let (d, n, seen) = drive("isAdopted", &["a-1"], &["{\"x\":1}"]);
        assert_eq!((d.as_str(), n), ("1", 1));
        assert_eq!(
            seen[0].sql,
            "SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1"
        );
        assert_eq!(seen[0].params, vec![Param::Text("a-1".into())]);
        assert_eq!(seen[0].mode, Mode::First);
        assert_eq!(drive("isAdopted", &["a-1"], &["null"]).0, "0");
    }

    #[test]
    fn adopt_one_run_in_param_order() {
        let (d, n, seen) = drive("adoptAgent", &["a-1", "u\"x", "1700000000"], &[""]);
        assert_eq!((d.as_str(), n), ("", 1));
        assert_eq!(seen[0].mode, Mode::Run);
        assert_eq!(
            seen[0].params,
            vec![
                Param::Text("a-1".into()),
                Param::Text("u\"x".into()),
                Param::Num("1700000000".into())
            ]
        );
    }

    #[test]
    fn wire_carries_all_and_batches() {
        let s = |mode| Stmt {
            mode,
            sql: "S".into(),
            params: vec![Param::Num("7".into())],
        };
        assert_eq!(
            encode(Some(Step::Need(vec![s(Mode::All), s(Mode::Run)]))),
            "N\n[{\"m\":\"all\",\"s\":\"S\",\"p\":[7]},{\"m\":\"run\",\"s\":\"S\",\"p\":[7]}]"
        );
    }

    #[test]
    fn json_escapes_control_and_quote_characters() {
        let mut o = String::new();
        json_str("a\"b\\c\n\r\t\u{1}é", &mut o);
        assert_eq!(o, "\"a\\\"b\\\\c\\n\\r\\t\\u0001é\"");
    }

    #[test]
    fn malformed_calls_degrade_without_panicking() {
        assert_eq!(run(&[]), "");
        // a count larger than the frame is a short argument list, an error
        assert_eq!(
            run(&["isAdopted", "9"]),
            "E\nio op isAdopted: short argument list (0 of 9 sent)"
        );
        assert_eq!(
            run(&["isAdopted", "0"]),
            "E\nio op isAdopted: short argument list (0 given)"
        );
        // a non-numeric count reads as zero args: the op then has no argument
        assert_eq!(
            run(&["isAdopted", "x", "a"]),
            "E\nio op isAdopted: short argument list (0 given)"
        );
    }

    #[test]
    fn replay_is_deterministic_and_asks_once() {
        let first = step("isAdopted", &["a"], &[]);
        assert_eq!(first, step("isAdopted", &["a"], &[]));
        assert!(matches!(first, Some(Step::Need(ref s)) if s.len() == 1));
        assert_eq!(
            step("isAdopted", &["a"], &["{\"x\":1}", "extra"]),
            Some(Step::Done("1".into()))
        );
    }

    #[test]
    fn adopt_waits_for_its_single_statement() {
        let Some(Step::Need(s)) = step("adoptAgent", &["a", "b", "1"], &[]) else {
            panic!("expected Need")
        };
        assert_eq!(s.len(), 1);
        assert!(
            s[0].sql
                .starts_with("INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at)")
        );
        assert!(s[0].sql.ends_with("ON CONFLICT (agent_id) DO NOTHING"));
        assert_eq!(
            step("adoptAgent", &["a", "b", "1"], &[""]),
            Some(Step::Done(String::new()))
        );
        assert_eq!(step("nope", &[], &[]), None);
    }

    fn modes(seen: &[Stmt]) -> Vec<Mode> {
        seen.iter().map(|s| s.mode).collect()
    }

    #[test]
    fn config_ops() {
        let (d, n, seen) = drive("getConfig", &["a"], &["{\"agent_id\":\"a\",\"version\":2}"]);
        assert_eq!((d.as_str(), n), ("{\"agent_id\":\"a\",\"version\":2}", 1));
        assert_eq!(seen[0].sql, "SELECT * FROM configs WHERE agent_id = ?1");
        assert_eq!(drive("getConfig", &["a"], &["null"]).0, "null");
        let (d, n, seen) = drive(
            "putConfig",
            &["a", "{}", "1700000000"],
            &["{\"version\":3}"],
        );
        assert_eq!((d.as_str(), n), ("3", 1));
        assert_eq!(
            seen[0].params,
            vec![text("a"), text("{}"), Param::Num("1700000000".into())]
        );
        assert!(seen[0].sql.starts_with(
            "INSERT INTO configs (agent_id, version, body, updated_at) VALUES (?1, 1, ?2, ?3)\n"
        ));
        assert_eq!(
            drive("putConfig", &["a", "{}", "1"], &["null"]).0,
            "ERR:config upsert returned no version"
        );
        assert_eq!(
            drive("putConfig", &["a", "{}", "1"], &["{\"version\":\"3\"}"]).0,
            "ERR:config upsert returned no version"
        );
    }

    #[test]
    fn put_config_if_answers_the_version_or_zero_when_it_moved() {
        let args = ["a", "{}", "1700000000", "4"];
        let (d, n, seen) = drive("putConfigIf", &args, &["{\"version\":5}"]);
        assert_eq!((d.as_str(), n), ("5", 1));
        assert!(seen[0].sql.contains("WHERE configs.version = ?4"));
        assert_eq!(seen[0].params[3], Param::Num("4".into()));
        assert_eq!(drive("putConfigIf", &args, &["null"]).0, "0");
    }

    #[test]
    fn tenant_and_site_ops() {
        let (d, _, seen) = drive("upsertTenant", &["t", "N", "1", "9"], &["1"]);
        assert_eq!(d, "");
        assert_eq!(
            seen[0].params,
            vec![
                text("t"),
                text("N"),
                Param::Num("1".into()),
                Param::Num("9".into())
            ]
        );
        assert_eq!(modes(&seen), vec![Mode::Run]);
        assert_eq!(drive("getTenant", &["t"], &["null"]).0, "null");
        let (d, n, seen) = drive("listTenants", &[], &["[{\"id\":\"a\"}]"]);
        assert_eq!(
            (d.as_str(), n, modes(&seen)),
            ("[{\"id\":\"a\"}]", 1, vec![Mode::All])
        );
        assert_eq!(seen[0].sql, "SELECT * FROM tenants ORDER BY id");
        let (_, _, seen) = drive("ensureSite", &["t", "s", "5"], &["0"]);
        assert_eq!(
            seen[0].params,
            vec![text("t"), text("s"), Param::Num("5".into())]
        );
    }

    #[test]
    fn test_run_ops_batch_and_clamp() {
        let (d, n, seen) = drive(
            "insertTestRun",
            &["s", "c", "1", "2", "1", "b"],
            &["{\"id\":42}", "3"],
        );
        assert_eq!(
            (d.as_str(), n, modes(&seen)),
            ("42", 2, vec![Mode::First, Mode::Run])
        );
        assert_eq!(seen[1].params, vec![text("s"), Param::Num("20".into())]);
        assert_eq!(
            drive(
                "insertTestRun",
                &["s", "c", "1", "2", "1", "b"],
                &["null", "0"]
            )
            .0,
            "ERR:test_runs insert returned no id"
        );
        let limit = |l: &str| drive("listTestRuns", &["s", l], &["[]"]).2[0].params[1].clone();
        assert_eq!(limit("0"), Param::Num("1".into()));
        assert_eq!(limit("-5"), Param::Num("1".into()));
        assert_eq!(limit("7"), Param::Num("7".into()));
        assert_eq!(limit("999"), Param::Num("20".into()));
        assert_eq!(limit("NaN"), Param::Num("null".into()));
    }

    #[test]
    fn product_key_ops() {
        let (_, n, seen) = drive("insertProductKey", &["i", "p", "h", "l", "5"], &["1"]);
        assert_eq!(n, 1);
        assert_eq!(seen[0].params.len(), 5);
        assert_eq!(drive("findLiveKey", &["h"], &["null"]).0, "null");
        assert_eq!(
            drive("touchProductKey", &["i", "7"], &["1"]).2[0].params,
            vec![text("i"), Param::Num("7".into())]
        );
        assert_eq!(drive("listProductKeys", &[], &["[]"]).2[0].mode, Mode::All);
        assert_eq!(drive("revokeProductKey", &["i", "7"], &["1"]).0, "1");
        assert_eq!(drive("revokeProductKey", &["i", "7"], &["0"]).0, "0");
    }

    #[test]
    fn wire_carries_errors() {
        assert_eq!(
            run(&["putConfig", "3", "a", "b", "1", "null"]),
            "E\nconfig upsert returned no version"
        );
    }

    #[test]
    fn wire_form() {
        assert_eq!(
            run(&["isAdopted", "1", "a\"1"]),
            "N\n[{\"m\":\"first\",\"s\":\"SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1\",\"p\":[\"a\\\"1\"]}]"
        );
        assert_eq!(run(&["isAdopted", "1", "a", "null"]), "D\n0");
        assert_eq!(run(&["adoptAgent", "3", "a", "b", "5", ""]), "D\n");
        assert_eq!(run(&["nope", "0"]), "");
    }

    fn wire(name: &str, args: &[&str], results: &[&str]) -> String {
        let n = args.len().to_string();
        let mut v = vec![name, n.as_str()];
        v.extend(args);
        v.extend(results);
        super::run(&v)
    }

    #[test]
    fn null_is_typed_not_a_sentinel() {
        let sql_params = |out: &str| {
            out.split("\"p\":")
                .nth(1)
                .unwrap()
                .trim_end_matches("}]")
                .to_string()
        };
        // a lone NUL string stays a string, the empty string stays empty, z is NULL
        assert_eq!(
            sql_params(&wire("getConfig", &["s\u{0}"], &[])),
            "[\"\\u0000\"]"
        );
        assert_eq!(sql_params(&wire("getConfig", &["s"], &[])), "[\"\"]");
        assert_eq!(sql_params(&wire("getConfig", &["z"], &[])), "[null]");
        let two = |a: &[&str]| sql_params(&wire("adoptAgent", a, &[]));
        assert_eq!(two(&["sa", "sb", "z"]), "[\"a\",\"b\",null]");
        assert_eq!(two(&["sa", "z", "s7"]), "[\"a\",null,7]");
    }

    #[test]
    fn short_list_and_bad_tags_fail() {
        assert_eq!(
            wire("getConfig", &[], &[]),
            "E\nio op getConfig: short argument list (0 given)"
        );
        assert_eq!(
            wire("adoptAgent", &["sa"], &[]),
            "E\nio op adoptAgent: short argument list (1 given)"
        );
        assert_eq!(
            wire("getConfig", &["a"], &[]),
            "E\nio op getConfig: untagged argument"
        );
        assert_eq!(
            wire("getConfig", &["zz"], &[]),
            "E\nio op getConfig: untagged argument"
        );
        assert_eq!(
            wire("getConfig", &[""], &[]),
            "E\nio op getConfig: untagged argument"
        );
    }
}
