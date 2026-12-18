//! Host-IO for D1 (RT-3590 slice 15, ADR 0021): the wasm is synchronous and D1 is async, so an IO-bound
//! operation is a resumable step function. [`step`] runs it over the results gathered so far and answers
//! either `Need` (statements the host must run on D1) or `Done` (the final answer). The host runs the
//! statements, appends one result text per statement and calls again; the operation is deterministic, so it
//! replays from its first step (no state lives in wasm between calls). One generic trampoline in
//! `src/wasm/hubIo.ts` serves every op.
//!
//! Wire answer: `D\n<response>` or `N\n<json array of {"m":mode,"s":sql,"p":[params]}>`.
//! Result text per statement: `first` is the row as JSON or `null`, `all` the rows as a JSON array, `run` "".

/// How the host executes a statement on D1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// `.first()`: one row or null.
    First,
    /// `.all()`: every row (no op uses it yet; the host trampoline and the wire already carry it).
    #[allow(dead_code)]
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
}

/// One statement. Several in one `Need` run as a D1 batch.
#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    /// Execution mode.
    pub mode: Mode,
    /// SQL text, byte-identical to the TS it replaces.
    pub sql: &'static str,
    /// Bound parameters in `?n` order.
    pub params: Vec<Param>,
}

/// One step of an operation.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// The host must run these and call again with their results appended.
    Need(Vec<Stmt>),
    /// The final answer.
    Done(String),
}

/// `SELECT` of rt_adopted_agents, byte-identical to `repo/rtAdopted.ts`.
const IS_ADOPTED: &str = "SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1";
const ADOPT: &str = "INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at) VALUES (?1, ?2, ?3) ON CONFLICT (agent_id) DO NOTHING";

/// Runs op `name` over `args` and the `results` of the statements asked so far.
pub fn step(name: &str, args: &[&str], results: &[&str]) -> Option<Step> {
    let a = |i: usize| args.get(i).copied().unwrap_or("");
    match name {
        // isAdopted(agentId) -> "1" | "0"
        "isAdopted" => Some(match results.first() {
            None => Step::Need(vec![Stmt { mode: Mode::First, sql: IS_ADOPTED, params: vec![Param::Text(a(0).into())] }]),
            Some(r) => Step::Done(if *r == "null" { "0" } else { "1" }.into()),
        }),
        // adoptAgent(agentId, by, now) -> ""
        "adoptAgent" => Some(match results.first() {
            None => Step::Need(vec![Stmt {
                mode: Mode::Run,
                sql: ADOPT,
                params: vec![Param::Text(a(0).into()), Param::Text(a(1).into()), Param::Num(a(2).into())],
            }]),
            Some(_) => Step::Done(String::new()),
        }),
        _ => None,
    }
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
        Some(Step::Need(stmts)) => {
            let mut o = String::from("N\n[");
            for (i, s) in stmts.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(match s.mode {
                    Mode::First => "{\"m\":\"first\",\"s\":",
                    Mode::All => "{\"m\":\"all\",\"s\":",
                    Mode::Run => "{\"m\":\"run\",\"s\":",
                });
                json_str(s.sql, &mut o);
                o.push_str(",\"p\":[");
                for (j, p) in s.params.iter().enumerate() {
                    if j > 0 {
                        o.push(',');
                    }
                    match p {
                        Param::Text(t) => json_str(t, &mut o),
                        Param::Num(n) => o.push_str(n),
                    }
                }
                o.push_str("]}");
            }
            o.push(']');
            o
        }
    }
}

/// Entry for `dl_call`: args are `name, n, arg1..argn, result1..`.
pub fn run(a: &[&str]) -> String {
    let name = a.first().copied().unwrap_or("");
    let n = a.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let rest = a.get(2..).unwrap_or(&[]);
    let (args, results) = rest.split_at(n.min(rest.len()));
    encode(step(name, args, results))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scripted host: answers each statement from `rows` (in order) and counts the statements run.
    fn drive(name: &str, args: &[&str], rows: &[&str]) -> (String, usize, Vec<Stmt>) {
        let mut results: Vec<String> = Vec::new();
        let mut seen = Vec::new();
        loop {
            let r: Vec<&str> = results.iter().map(String::as_str).collect();
            match step(name, args, &r).expect("known op") {
                Step::Done(d) => return (d, results.len(), seen),
                Step::Need(stmts) => {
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
        assert_eq!(seen[0].sql, "SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1");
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
            vec![Param::Text("a-1".into()), Param::Text("u\"x".into()), Param::Num("1700000000".into())]
        );
    }

    #[test]
    fn wire_carries_all_and_batches() {
        let s = |mode| Stmt { mode, sql: "S", params: vec![Param::Num("7".into())] };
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
        // a count larger than the frame reads what is there; missing args are empty text
        assert_eq!(run(&["isAdopted", "9"]), encode(step("isAdopted", &[], &[])));
        // a non-numeric count reads as zero args: "a" is then a result
        assert_eq!(run(&["isAdopted", "x", "a"]), "D\n1");
    }

    #[test]
    fn replay_is_deterministic_and_asks_once() {
        let first = step("isAdopted", &["a"], &[]);
        assert_eq!(first, step("isAdopted", &["a"], &[]));
        assert!(matches!(first, Some(Step::Need(ref s)) if s.len() == 1));
        assert_eq!(step("isAdopted", &["a"], &["{\"x\":1}", "extra"]), Some(Step::Done("1".into())));
    }

    #[test]
    fn adopt_waits_for_its_single_statement() {
        let Some(Step::Need(s)) = step("adoptAgent", &["a", "b", "1"], &[]) else { panic!("expected Need") };
        assert_eq!(s.len(), 1);
        assert!(s[0].sql.starts_with("INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at)"));
        assert!(s[0].sql.ends_with("ON CONFLICT (agent_id) DO NOTHING"));
        assert_eq!(step("adoptAgent", &["a", "b", "1"], &[""]), Some(Step::Done(String::new())));
        assert_eq!(step("nope", &[], &[]), None);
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
}
