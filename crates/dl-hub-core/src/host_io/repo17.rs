//! Host-IO ops of the slice 17 repo modules (RT-3590): selftest and commands. SQL text is byte-identical to the TypeScript
//! it replaces (differential golden: `test/golden/hostIoRepo17.json`). Arguments arrive typed (`Arg`), NULL is `Arg::Null`.

use super::{Arg, Mode, Stmt, num, one, opt_text, text};

/// Runs kept per agent (KEEP_RUNS in repo/selftest.ts).
const KEEP_RUNS: &str = "20";
const SAVE_SELFTEST: &str = r#"INSERT INTO selftest_runs (id, agent_id, run_id, trigger, started_at, finished_at, agent_version,
                                    summary_json, checks_json, received_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (agent_id, run_id) DO UPDATE SET
           trigger = excluded.trigger, started_at = excluded.started_at, finished_at = excluded.finished_at,
           agent_version = excluded.agent_version, summary_json = excluded.summary_json,
           checks_json = excluded.checks_json, received_at = excluded.received_at"#;
const TRIM_SELFTEST: &str = r#"DELETE FROM selftest_runs WHERE agent_id = ?1 AND id NOT IN (
           SELECT id FROM selftest_runs WHERE agent_id = ?1 ORDER BY received_at DESC, id DESC LIMIT ?2)"#;
const LATEST_SELFTEST: &str =
    r#"SELECT * FROM selftest_runs WHERE agent_id = ?1 ORDER BY received_at DESC, id DESC LIMIT 1"#;
const SELFTEST_HISTORY: &str = r#"SELECT id, agent_id, run_id, trigger, started_at, finished_at, agent_version, summary_json, received_at
               FROM selftest_runs WHERE agent_id = ?1 ORDER BY received_at DESC, id DESC"#;
const LATEST_PER_AGENT: &str = r#"SELECT s.*, a.tenant_id, a.site_id, a.hostname
               FROM selftest_runs s JOIN agents a ON a.id = s.agent_id
               WHERE s.id = (SELECT id FROM selftest_runs WHERE agent_id = s.agent_id ORDER BY received_at DESC, id DESC LIMIT 1)
               ORDER BY a.tenant_id, a.site_id, a.hostname"#;
const INSERT_COMMAND: &str = r#"INSERT INTO commands (id, agent_id, kind, module, args, created_at, expires_at, secret)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#;
const TAKE_PENDING: &str = r#"UPDATE commands SET delivered_at = ?2
         WHERE agent_id = ?1 AND delivered_at IS NULL AND expires_at > ?2
         RETURNING *"#;
const CLEAR_DELIVERED_SECRETS: &str = r#"UPDATE commands SET secret = NULL WHERE agent_id = ?1 AND secret IS NOT NULL AND (delivered_at IS NOT NULL OR expires_at <= ?2)"#;
const SAVE_RESULT: &str = r#"UPDATE commands SET result_ok = ?3, result_output = ?4, finished_at = ?5, result_at = ?6
       WHERE id = ?1 AND agent_id = ?2 AND result_at IS NULL"#;
const COMMAND_EXISTS: &str = r#"SELECT 1 AS x FROM commands WHERE id = ?1 AND agent_id = ?2"#;
const AGENT_COMMAND: &str = r#"SELECT * FROM commands WHERE id = ?1 AND agent_id = ?2"#;
const GET_COMMAND: &str = r#"SELECT * FROM commands WHERE id = ?1"#;
const CLEAR_EXPIRED: &str =
    r#"UPDATE commands SET secret = NULL WHERE secret IS NOT NULL AND expires_at <= ?1"#;
const LIST_COMMANDS: &str = r#"SELECT * FROM commands WHERE (?1 IS NULL OR agent_id = ?1) ORDER BY created_at DESC LIMIT 500"#;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        // one D1 batch of two statements, like the TypeScript
        "saveSelftest" => vec![vec![
            Stmt {
                mode: Mode::Run,
                sql: SAVE_SELFTEST.into(),
                params: (0..10)
                    .map(|i| {
                        if i < 2 || (2..4).contains(&i) || i == 6 || i == 7 || i == 8 {
                            text(a(i))
                        } else {
                            num(a(i))
                        }
                    })
                    .collect(),
            },
            Stmt {
                mode: Mode::Run,
                sql: TRIM_SELFTEST.into(),
                params: vec![text(a(1)), num(KEEP_RUNS)],
            },
        ]],
        "latestSelftest" => vec![one(Mode::First, LATEST_SELFTEST, vec![text(a(0))])],
        "selftestHistory" => vec![one(Mode::All, SELFTEST_HISTORY, vec![text(a(0))])],
        "latestSelftestPerAgent" => vec![one(Mode::All, LATEST_PER_AGENT, vec![])],
        "insertCommand" => vec![one(
            Mode::Run,
            INSERT_COMMAND,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                opt_text(a(3)),
                text(a(4)),
                num(a(5)),
                num(a(6)),
                opt_text(a(7)),
            ],
        )],
        // two statements, one D1 batch: the rows handed out, then the secrets cleared
        "takePending" => vec![vec![
            Stmt {
                mode: Mode::All,
                sql: TAKE_PENDING.into(),
                params: vec![text(a(0)), num(a(1))],
            },
            Stmt {
                mode: Mode::Run,
                sql: CLEAR_DELIVERED_SECRETS.into(),
                params: vec![text(a(0)), num(a(1))],
            },
        ]],
        "saveCommandResult" => vec![one(
            Mode::Run,
            SAVE_RESULT,
            vec![
                text(a(0)),
                text(a(1)),
                num(a(2)),
                text(a(3)),
                num(a(4)),
                num(a(5)),
            ],
        )],
        "commandExists" => vec![one(
            Mode::First,
            COMMAND_EXISTS,
            vec![text(a(0)), text(a(1))],
        )],
        "agentCommand" => vec![one(
            Mode::First,
            AGENT_COMMAND,
            vec![text(a(0)), text(a(1))],
        )],
        "getCommand" => vec![one(Mode::First, GET_COMMAND, vec![text(a(0))])],
        "clearExpiredSecrets" => vec![one(Mode::Run, CLEAR_EXPIRED, vec![num(a(0))])],
        "listCommands" => vec![one(Mode::All, LIST_COMMANDS, vec![opt_text(a(0))])],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        // rows, a row or the changed-row count as the host gave them
        "latestSelftest"
        | "selftestHistory"
        | "latestSelftestPerAgent"
        | "takePending"
        | "saveCommandResult"
        | "commandExists"
        | "agentCommand"
        | "getCommand"
        | "listCommands" => Ok(r0.into()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Mode, Param, Step, step};

    #[test]
    fn selftest_save_is_one_two_statement_batch() {
        let row = ["i", "a", "r", "t", "1", "2", "v", "{}", "[]", "3"];
        let Some(Step::Need(s)) = step("saveSelftest", &row, &[]) else {
            panic!("one round")
        };
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[1].params,
            vec![Param::Text("a".into()), Param::Num("20".into())]
        );
        assert_eq!(s[0].params[4], Param::Num("1".into()));
        assert_eq!(s[0].params[9], Param::Num("3".into()));
        assert!(
            matches!(step("saveSelftest", &row, &["1", "0"]), Some(Step::Done(d)) if d.is_empty())
        );
    }

    #[test]
    fn take_pending_hands_the_rows_back() {
        let Some(Step::Need(s)) = step("takePending", &["a", "5"], &[]) else {
            panic!("one round")
        };
        assert_eq!((s[0].mode, s[1].mode), (Mode::All, Mode::Run));
        assert_eq!(
            step("takePending", &["a", "5"], &["[]", "0"]),
            Some(Step::Done("[]".into()))
        );
    }
}
