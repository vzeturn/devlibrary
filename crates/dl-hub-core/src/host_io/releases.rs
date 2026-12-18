//! Host-IO ops of the releases repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17h.json`).

use super::{Arg, Mode, Stmt, num, one, opt_num, opt_text, text};

const PUT_RELEASE: &str = r#"INSERT INTO releases (product, version, channel, manifest, published_at, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6)
       ON CONFLICT (product, version, channel) DO UPDATE SET manifest = excluded.manifest,
         published_at = excluded.published_at, created_at = excluded.created_at"#;
const GET_RELEASE: &str =
    r#"SELECT * FROM releases WHERE product = ?1 AND version = ?2 AND channel = ?3"#;
const LATEST_RELEASE: &str = r#"SELECT * FROM releases r WHERE product = ?1 AND channel = ?2
       AND NOT EXISTS (SELECT 1 FROM release_pauses p WHERE p.product = r.product AND p.version = r.version)
       ORDER BY published_at DESC LIMIT 1"#;
/// RT-3936 S10: the payload line's newest release; a stable 2.x+ release is a gated one, offered only when ?3 = '1'
/// (the agent's channel_override is canary). Canary answers are unchanged.
const LATEST_PAYLOAD_RELEASE: &str = r#"SELECT * FROM releases r WHERE product = ?1 AND channel = ?2
       AND NOT EXISTS (SELECT 1 FROM release_pauses p WHERE p.product = r.product AND p.version = r.version)
       AND (?2 <> 'stable' OR ?3 = '1' OR CAST(substr(version, 1, instr(version || '.', '.') - 1) AS INTEGER) < 2)
       ORDER BY published_at DESC LIMIT 1"#;
const LIST_RELEASES: &str = r#"SELECT r.product, r.version, r.channel, r.published_at, r.created_at,
              EXISTS (SELECT 1 FROM release_pauses p WHERE p.product = r.product AND p.version = r.version) AS paused
       FROM releases r ORDER BY r.product, r.published_at DESC, r.channel LIMIT 200"#;
const PREVIOUS_VERSION: &str = r#"SELECT version FROM releases WHERE product = ?1 AND version <> ?2 AND published_at < ?3
       ORDER BY (channel = 'stable') DESC, published_at DESC LIMIT 1"#;
const GATE_AGENTS: &str = r#"SELECT v.agent_id, v.first_seen, v.last_seen, v.rolled_back,
                (SELECT h.version FROM heartbeats h WHERE h.agent_id = v.agent_id) AS current_version
         
  FROM agent_versions v
  JOIN agents a ON a.id = v.agent_id
  JOIN tenants t ON t.id = a.tenant_id
  WHERE v.product = ?1 AND v.version = ?2 AND a.revoked_at IS NULL
    AND COALESCE(a.channel_override, CASE WHEN t.demo = 1 THEN 'canary' ELSE 'stable' END) = 'canary'"#;
const GATE_MODULES: &str = r#"SELECT m.agent_id, m.name, m.state FROM agent_modules m WHERE m.agent_id IN (SELECT v.agent_id 
  FROM agent_versions v
  JOIN agents a ON a.id = v.agent_id
  JOIN tenants t ON t.id = a.tenant_id
  WHERE v.product = ?1 AND v.version = ?2 AND a.revoked_at IS NULL
    AND COALESCE(a.channel_override, CASE WHEN t.demo = 1 THEN 'canary' ELSE 'stable' END) = 'canary')"#;
const FINGERPRINTS_ERRORS: &str = r#"SELECT rv.fingerprint FROM report_versions rv
       WHERE rv.version = ?1 AND rv.severity IN ('error', 'critical')
         AND NOT (EXISTS (SELECT 1 FROM reports r WHERE r.fingerprint = rv.fingerprint)
                  AND NOT EXISTS (SELECT 1 FROM reports r JOIN agents a ON a.id = r.agent_id
                                  WHERE r.fingerprint = rv.fingerprint AND a.revoked_at IS NULL))
         AND (?2 IS NULL OR NOT EXISTS (SELECT 1 FROM reports r WHERE r.fingerprint = rv.fingerprint AND r.first_seen < ?2))"#;
const FINGERPRINTS_ALL: &str = r#"SELECT fingerprint FROM report_versions WHERE version = ?1"#;
const PROMOTE_RELEASE: &str = r#"INSERT INTO releases (product, version, channel, manifest, published_at, created_at)
         VALUES (?1, ?2, 'stable', ?3, ?4, ?5)
         ON CONFLICT (product, version, channel) DO UPDATE SET manifest = excluded.manifest,
           published_at = excluded.published_at, created_at = excluded.created_at"#;
const INSERT_PROMOTION: &str = r#"INSERT INTO promotions (id, product, version, forced, reason, checks, promoted_at, bump)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#;
const LIST_PROMOTIONS: &str =
    r#"SELECT * FROM promotions WHERE product = ?1 AND version = ?2 ORDER BY promoted_at DESC"#;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    let run = |sql: &'static str, params| Stmt {
        mode: Mode::Run,
        sql: sql.into(),
        params,
    };
    Some(match name {
        "putRelease" => vec![one(
            Mode::Run,
            PUT_RELEASE,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                num(a(4)),
                num(a(5)),
            ],
        )],
        "getRelease" => vec![one(
            Mode::First,
            GET_RELEASE,
            vec![text(a(0)), text(a(1)), text(a(2))],
        )],
        "latestRelease" => vec![one(
            Mode::First,
            LATEST_RELEASE,
            vec![text(a(0)), text(a(1))],
        )],
        "latestPayloadRelease" => vec![one(
            Mode::First,
            LATEST_PAYLOAD_RELEASE,
            vec![text(a(0)), text(a(1)), text(a(2))],
        )],
        "listReleases" => vec![one(Mode::All, LIST_RELEASES, vec![])],
        "previousVersion" => vec![one(
            Mode::First,
            PREVIOUS_VERSION,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        // two statements, one D1 batch: the canary agents, then their modules; answered as `[agents, modules]`
        "gateAgents" => vec![vec![
            Stmt {
                mode: Mode::All,
                sql: GATE_AGENTS.into(),
                params: vec![text(a(0)), text(a(1))],
            },
            Stmt {
                mode: Mode::All,
                sql: GATE_MODULES.into(),
                params: vec![text(a(0)), text(a(1))],
            },
        ]],
        // args: version, errors only ("1"/"0"), published at|null
        "fingerprintsFor" => {
            if a(1) == Arg::S("1") {
                vec![one(
                    Mode::All,
                    FINGERPRINTS_ERRORS,
                    vec![text(a(0)), opt_num(a(2))],
                )]
            } else {
                vec![one(Mode::All, FINGERPRINTS_ALL, vec![text(a(0))])]
            }
        }
        // args: stable product, version, manifest, published at, created at, then id, product, version, forced (1/0), reason|null,
        // checks, promoted at, bump; one D1 batch
        "insertPromotion" => vec![vec![
            run(
                PROMOTE_RELEASE,
                vec![text(a(0)), text(a(1)), text(a(2)), num(a(3)), num(a(4))],
            ),
            run(
                INSERT_PROMOTION,
                vec![
                    text(a(5)),
                    text(a(6)),
                    text(a(7)),
                    num(a(8)),
                    opt_text(a(9)),
                    text(a(10)),
                    num(a(11)),
                    text(a(12)),
                ],
            ),
        ]],
        "listPromotions" => vec![one(
            Mode::All,
            LIST_PROMOTIONS,
            vec![text(a(0)), text(a(1))],
        )],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "getRelease" | "latestRelease" | "latestPayloadRelease" | "listReleases" | "previousVersion" | "fingerprintsFor"
        | "listPromotions" => Ok(r0.into()),
        "gateAgents" => Ok(format!(
            "[{r0},{}]",
            results.get(1).copied().unwrap_or("[]")
        )),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Mode, Param, Step, step};

    #[test]
    fn latest_payload_release_gates_major_two_unless_allowed() {
        let Some(Step::Need(s)) = step("latestPayloadRelease", &["dl-agent", "stable", "0"], &[]) else {
            panic!("one round")
        };
        assert_eq!(s[0].mode, Mode::First);
        assert!(s[0].sql.contains("< 2"));
        assert_eq!(
            s[0].params,
            vec![
                Param::Text("dl-agent".into()),
                Param::Text("stable".into()),
                Param::Text("0".into())
            ]
        );
        assert_eq!(
            step("latestPayloadRelease", &["dl-agent", "stable", "0"], &["null"]),
            Some(Step::Done("null".into()))
        );
    }
}
