//! Host-IO ops of heartbeats and sites (RT-3590 slice 17), SQL byte-identical to the TypeScript they replace
//! (differential golden: `test/golden/hostIoRepo17b.json`).

use super::{Arg, Mode, Param, Stmt, num, one, opt_text, text};

const SAVE_HEARTBEAT: &str = r#"INSERT INTO heartbeats (agent_id, received_at, version, channel, body) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (agent_id) DO UPDATE SET received_at = excluded.received_at, version = excluded.version,
           channel = excluded.channel, body = excluded.body"#;
const DELETE_MODULES: &str = r#"DELETE FROM agent_modules WHERE agent_id = ?1"#;
const INSERT_MODULE: &str = r#"INSERT INTO agent_modules (agent_id, name, state, detail, restarts, last_error, updated_at)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"#;
const UPSERT_VERSION: &str = r#"INSERT INTO agent_versions (agent_id, product, version, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT (agent_id, product, version) DO UPDATE SET last_seen = excluded.last_seen"#;
const LAUNCHER_VERSION: &str = r#"INSERT INTO agent_versions (agent_id, product, version, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)
           ON CONFLICT (agent_id, product, version) DO UPDATE SET last_seen = excluded.last_seen"#;
const UPDATE_AGENT: &str = r#"UPDATE agents SET version = ?2, last_seen_at = ?3, hostname = COALESCE(?4, hostname) WHERE id = ?1"#;
const ROLLED_BACK_VERSION: &str = r#"INSERT INTO agent_versions (agent_id, product, version, first_seen, last_seen, rolled_back)
           VALUES (?1, ?2, ?3, ?4, ?4, 1)
           ON CONFLICT (agent_id, product, version) DO UPDATE SET rolled_back = 1"#;
const SAVE_SURVEY: &str = r#"INSERT INTO agent_surveys (agent_id, received_at, body) VALUES (?1, ?2, ?3)
       ON CONFLICT (agent_id) DO UPDATE SET received_at = excluded.received_at, body = excluded.body"#;
const GET_SURVEY: &str = r#"SELECT * FROM agent_surveys WHERE agent_id = ?1"#;
const SITE_AGENTS_HEAD: &str = r#"SELECT a.id AS agent_id, a.tenant_id, a.site_id, a.hostname, s.received_at AS survey_at, s.body AS survey
       FROM agents a LEFT JOIN agent_surveys s ON s.agent_id = a.id
       WHERE "#;
const SITE_AGENTS_TAIL: &str = r#" ORDER BY a.tenant_id, a.site_id, a.hostname"#;
const GET_REQUIREMENT: &str = r#"SELECT * FROM site_requirements WHERE product = ?1"#;
const LIST_REQUIREMENTS: &str = r#"SELECT * FROM site_requirements ORDER BY product"#;
const PUT_REQUIREMENT: &str = r#"INSERT INTO site_requirements (product, body, updated_at) VALUES (?1, ?2, ?3)
       ON CONFLICT (product) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at"#;
const DELETE_REQUIREMENT: &str = r#"DELETE FROM site_requirements WHERE product = ?1"#;

fn st(mode: Mode, sql: &'static str, params: Vec<Param>) -> Stmt {
    Stmt {
        mode,
        sql: sql.into(),
        params,
    }
}

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(
    name: &str,
    args: &[Arg<'x>],
    a: &dyn Fn(usize) -> Arg<'x>,
) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        // args: agent, product, version, channel, raw body, now, hostname|null, survey text|null, rolled-back version|null,
        // launcher version|null, then 5 per module (name, state, detail|null, restarts, last error|null); one D1 batch
        "saveHeartbeat" => {
            let mut v = vec![
                st(
                    Mode::Run,
                    SAVE_HEARTBEAT,
                    vec![text(a(0)), num(a(5)), text(a(2)), text(a(3)), text(a(4))],
                ),
                st(Mode::Run, DELETE_MODULES, vec![text(a(0))]),
            ];
            for m in args.get(10..).unwrap_or(&[]).chunks(5) {
                let g = |i: usize| m.get(i).copied().unwrap_or(Arg::Null);
                v.push(st(
                    Mode::Run,
                    INSERT_MODULE,
                    vec![
                        text(a(0)),
                        text(g(0)),
                        text(g(1)),
                        opt_text(g(2)),
                        num(g(3)),
                        opt_text(g(4)),
                        num(a(5)),
                    ],
                ));
            }
            v.push(st(
                Mode::Run,
                UPSERT_VERSION,
                vec![text(a(0)), text(a(1)), text(a(2)), num(a(5))],
            ));
            v.push(st(
                Mode::Run,
                UPDATE_AGENT,
                vec![text(a(0)), text(a(2)), num(a(5)), opt_text(a(6))],
            ));
            if a(7) != Arg::Null {
                v.push(st(
                    Mode::Run,
                    SAVE_SURVEY,
                    vec![text(a(0)), num(a(5)), text(a(7))],
                ));
            }
            if a(8) != Arg::Null {
                v.push(st(
                    Mode::Run,
                    ROLLED_BACK_VERSION,
                    vec![text(a(0)), text(a(1)), text(a(8)), num(a(5))],
                ));
            }
            if a(9) != Arg::Null {
                let launcher = match a(1) {
                    Arg::S(p) => format!("{p}-launcher"),
                    Arg::Null => "null-launcher".into(),
                };
                v.push(st(
                    Mode::Run,
                    LAUNCHER_VERSION,
                    vec![text(a(0)), Param::Text(launcher), text(a(9)), num(a(5))],
                ));
            }
            vec![v]
        }
        "getSurvey" => vec![one(Mode::First, GET_SURVEY, vec![text(a(0))])],
        // args: tenant id|null (falsy skips it), agent-id filter given ("1") or not ("0"), the agent ids
        "siteAgents" => {
            let given = a(1) == Arg::S("1");
            let ids = args.get(2..).unwrap_or(&[]);
            if given && ids.is_empty() {
                return Some(vec![]);
            }
            let mut where_ = vec!["a.revoked_at IS NULL".to_string()];
            let mut binds: Vec<Param> = vec![];
            if !matches!(a(0), Arg::Null | Arg::S("")) {
                binds.push(text(a(0)));
                where_.push(format!("a.tenant_id = ?{}", binds.len()));
            }
            if given {
                let marks: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        binds.push(text(*id));
                        format!("?{}", binds.len())
                    })
                    .collect();
                where_.push(format!("a.id IN ({})", marks.join(", ")));
            }
            vec![vec![Stmt {
                mode: Mode::All,
                sql: format!(
                    "{SITE_AGENTS_HEAD}{}{SITE_AGENTS_TAIL}",
                    where_.join(" AND ")
                )
                .into(),
                params: binds,
            }]]
        }
        "getRequirement" => vec![one(Mode::First, GET_REQUIREMENT, vec![text(a(0))])],
        "listRequirements" => vec![one(Mode::All, LIST_REQUIREMENTS, vec![])],
        "putRequirement" => vec![one(
            Mode::Run,
            PUT_REQUIREMENT,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        "deleteRequirement" => vec![one(Mode::Run, DELETE_REQUIREMENT, vec![text(a(0))])],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "getSurvey" | "getRequirement" | "listRequirements" => Ok(r0.into()),
        // an empty agent-id filter asks nothing
        "siteAgents" => Ok(if results.is_empty() { "[]" } else { r0 }.into()),
        "deleteRequirement" => Ok(if r0 != "0" { "1" } else { "0" }.into()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Mode, Param, Step, step};

    #[test]
    fn heartbeat_statements_follow_the_typescript_order() {
        let mut args = vec!["a", "p", "1.0", "stable", "{}", "5", "h", "S", "0.9", "2.0"];
        args.extend(["m", "running", "d", "1", "e"]);
        let Some(Step::Need(s)) = step("saveHeartbeat", &args, &[]) else {
            panic!("one round")
        };
        assert_eq!(s.len(), 8);
        assert_eq!(s[6].params[1], Param::Text("p".into()));
        assert_eq!(s[7].params[1], Param::Text("p-launcher".into()));
    }

    #[test]
    fn site_agents_numbers_its_binds() {
        let Some(Step::Need(s)) = step("siteAgents", &["t", "1", "x", "y"], &[]) else {
            panic!("one round")
        };
        assert!(
            s[0].sql
                .contains("a.tenant_id = ?1 AND a.id IN (?2, ?3) ORDER BY")
        );
        assert_eq!(s[0].mode, Mode::All);
        assert_eq!(
            step("siteAgents", &["", "1"], &[]),
            Some(Step::Done("[]".into()))
        );
    }
}
