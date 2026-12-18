//! Host-IO ops of the release watch repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17e.json`).

use super::{Arg, Mode, Stmt, num, one, text};

const ADD_CANARY: &str = r#"INSERT INTO site_canaries (tenant_id, site_id, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (tenant_id, site_id) DO NOTHING"#;
const REMOVE_CANARY: &str = r#"DELETE FROM site_canaries WHERE tenant_id = ?1 AND site_id = ?2"#;
const LIST_CANARIES: &str = r#"SELECT * FROM site_canaries ORDER BY tenant_id, site_id"#;
const LANE_STARTED: &str = r#"SELECT MIN(created_at) AS at FROM site_canaries"#;
const IS_CANARY: &str =
    r#"SELECT 1 AS hit FROM site_canaries WHERE tenant_id = ?1 AND site_id IN (?2, ?3) LIMIT 1"#;
const GET_WATCH: &str = r#"SELECT verdict, reasons, decided_at FROM release_watch WHERE product = ?1 AND version = ?2 AND promoted_at = ?3"#;
const PUT_WATCH: &str = r#"INSERT INTO release_watch (product, version, promoted_at, verdict, reasons, decided_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
       ON CONFLICT (product, version, promoted_at) DO NOTHING"#;
const WATCH_AGENTS: &str = r#"SELECT a.id AS agent_id,
                (SELECT h.received_at FROM heartbeats h WHERE h.agent_id = a.id) AS beat,
                (SELECT h.version FROM heartbeats h WHERE h.agent_id = a.id) AS current_version,
                COALESCE((SELECT v.rolled_back FROM agent_versions v WHERE v.agent_id = a.id AND v.product = ?1 AND v.version = ?2), 0) AS rolled_back,
                (SELECT json_extract(t.summary_json, '$.fail') FROM selftest_runs t WHERE t.agent_id = a.id AND t.agent_version = ?2
                   ORDER BY t.received_at DESC, t.id DESC LIMIT 1) AS fails
         FROM agents a JOIN site_canaries s ON s.tenant_id = a.tenant_id AND s.site_id IN (a.site_id, '*')
                 WHERE a.revoked_at IS NULL AND EXISTS (SELECT 1 FROM agent_versions pv WHERE pv.agent_id = a.id AND pv.product = ?1)"#;
const WATCH_MODULES: &str = r#"SELECT m.agent_id, m.name, m.state FROM agent_modules m WHERE m.agent_id IN (SELECT a.id FROM agents a JOIN site_canaries s ON s.tenant_id = a.tenant_id AND s.site_id IN (a.site_id, '*')
                 WHERE a.revoked_at IS NULL AND EXISTS (SELECT 1 FROM agent_versions pv WHERE pv.agent_id = a.id AND pv.product = ?1))"#;
const NEWER_PULLED_BACK: &str = r#"SELECT 1 AS hit FROM release_watch WHERE product = ?1 AND version <> ?2 AND verdict = 'bad' AND promoted_at > ?3 LIMIT 1"#;
const CLEAR_WATCH: &str = r#"DELETE FROM release_watch WHERE product = ?1 AND version = ?2"#;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        "addSiteCanary" => vec![one(
            Mode::Run,
            ADD_CANARY,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        "removeSiteCanary" => vec![one(Mode::Run, REMOVE_CANARY, vec![text(a(0)), text(a(1))])],
        "listSiteCanaries" => vec![one(Mode::All, LIST_CANARIES, vec![])],
        "laneStartedAt" => vec![one(Mode::First, LANE_STARTED, vec![])],
        // args: tenant, site, the any-site marker
        "isSiteCanary" => vec![one(
            Mode::First,
            IS_CANARY,
            vec![text(a(0)), text(a(1)), text(a(2))],
        )],
        "getWatch" => vec![one(
            Mode::First,
            GET_WATCH,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        "putWatch" => vec![one(
            Mode::Run,
            PUT_WATCH,
            vec![
                text(a(0)),
                text(a(1)),
                num(a(2)),
                text(a(3)),
                text(a(4)),
                num(a(5)),
            ],
        )],
        // two statements, one D1 batch: the agents, then their modules; answered as `[agents, modules]`
        "watchAgents" => vec![vec![
            Stmt {
                mode: Mode::All,
                sql: WATCH_AGENTS.into(),
                params: vec![text(a(0)), text(a(1))],
            },
            Stmt {
                mode: Mode::All,
                sql: WATCH_MODULES.into(),
                params: vec![text(a(0))],
            },
        ]],
        "newerPulledBack" => vec![one(
            Mode::First,
            NEWER_PULLED_BACK,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        "clearWatch" => vec![one(Mode::Run, CLEAR_WATCH, vec![text(a(0)), text(a(1))])],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "listSiteCanaries" | "laneStartedAt" | "getWatch" => Ok(r0.into()),
        "removeSiteCanary" => Ok(if r0 != "0" { "1" } else { "0" }.into()),
        "isSiteCanary" | "newerPulledBack" => Ok(if r0 != "null" { "1" } else { "0" }.into()),
        "watchAgents" => Ok(format!(
            "[{r0},{}]",
            results.get(1).copied().unwrap_or("[]")
        )),
        _ => return None,
    })
}
