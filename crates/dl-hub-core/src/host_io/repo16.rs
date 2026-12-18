//! Slice 16 repo modules for the host-IO protocol (RT-3590, ADR 0021): audit, schemaSnapshots, diagnostics, bench,
//! agents, lanes, holds and edgeCerts. SQL text is byte-identical to the TypeScript it replaced (golden
//! `test/golden/hostIoRepo16.json`). A nullable argument arrives as the NUL text (see `opt_text`).

use super::{Arg, Mode, Stmt, arg_str, num, one, opt_num, opt_text, text};
use crate::js::{js_num_str, js_to_number};

const INSERT_AUDIT: &str = r#"INSERT INTO admin_audit (at, actor, method, path, body) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id"#;
const FINISH_AUDIT: &str = r#"UPDATE admin_audit SET status = ?2, error = ?3 WHERE id = ?1"#;
const LIST_AUDIT: &str = r#"SELECT * FROM admin_audit
       WHERE (?1 IS NULL OR at >= ?1) AND (?2 IS NULL OR actor = ?2) AND (?3 IS NULL OR substr(path, 1, length(?3)) = ?3) AND (?5 IS NULL OR instr(path, ?5) > 0)
       ORDER BY id DESC LIMIT ?4"#;
const SAVE_SNAPSHOT: &str = r#"INSERT INTO schema_snapshots (id, agent_id, tenant_id, site_id, db_name, schema_hash, server_version,
                                         agent_version, table_count, routine_count, payload_json, first_seen, last_seen)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
           ON CONFLICT (agent_id, db_name, schema_hash) DO UPDATE SET
             last_seen = excluded.last_seen, server_version = excluded.server_version,
             agent_version = excluded.agent_version"#;
const LIST_SNAPSHOTS_OF: &str = r#"SELECT id, agent_id, tenant_id, site_id, db_name, schema_hash, server_version, agent_version,
                table_count, routine_count, first_seen, last_seen FROM schema_snapshots WHERE agent_id = ?1 ORDER BY db_name, last_seen DESC"#;
const LIST_SNAPSHOTS: &str = r#"SELECT id, agent_id, tenant_id, site_id, db_name, schema_hash, server_version, agent_version,
                table_count, routine_count, first_seen, last_seen FROM schema_snapshots ORDER BY agent_id, db_name, last_seen DESC"#;
const GET_SNAPSHOT: &str = r#"SELECT * FROM schema_snapshots WHERE id = ?1"#;
const INSERT_DIAG: &str = r#"INSERT INTO diagnostics (id, agent_id, tenant_id, site_id, r2_key, size, sha256, command_id, agent_version, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"#;
const DIAG_FOR_COMMAND: &str = r#"SELECT 1 AS x FROM diagnostics WHERE command_id = ?1"#;
const COUNT_DIAG: &str =
    r#"SELECT COUNT(*) AS n FROM diagnostics WHERE agent_id = ?1 AND created_at >= ?2"#;
const LIST_DIAG: &str = r#"SELECT * FROM diagnostics
       WHERE (?1 IS NULL OR agent_id = ?1) AND (?2 IS NULL OR tenant_id = ?2)
       ORDER BY created_at DESC, id DESC LIMIT ?3"#;
const GET_DIAG: &str = r#"SELECT * FROM diagnostics WHERE id = ?1"#;
const INSERT_BENCH: &str = r#"INSERT INTO bench_bundles (id, tenant_id, site_id, label, enroll_code_id, steps_enc, created_at, expires_at, max_fetches)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"#;
const TAKE_FETCH: &str = r#"UPDATE bench_bundles SET fetch_count = fetch_count + 1
       WHERE id = ?1 AND revoked_at IS NULL AND expires_at > ?2 AND fetch_count < max_fetches
       RETURNING *"#;
const LIST_BENCH: &str = r#"SELECT b.id, b.tenant_id, b.site_id, b.label, b.enroll_code_id, b.created_at, b.expires_at,
                      b.fetch_count, b.max_fetches, b.revoked_at, c.used_at AS code_used_at
               FROM bench_bundles b LEFT JOIN enroll_codes c ON c.id = b.enroll_code_id
               ORDER BY b.created_at DESC LIMIT 200"#;
const REVOKE_BUNDLE: &str =
    r#"UPDATE bench_bundles SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL"#;
const REVOKE_BUNDLE_CODE: &str = r#"UPDATE enroll_codes SET revoked_at = ?2
         WHERE id = (SELECT enroll_code_id FROM bench_bundles WHERE id = ?1 AND revoked_at = ?2)
           AND revoked_at IS NULL AND used_at IS NULL"#;
const GET_AGENT: &str = r#"SELECT * FROM agents WHERE id = ?1"#;
const TENANT_DEMO: &str = r#"SELECT demo FROM tenants WHERE id = ?1"#;
const LIST_AGENTS: &str = r#"
    SELECT a.*, t.demo AS tenant_demo, h.received_at AS heartbeat_at, h.version AS heartbeat_version,
           h.body AS heartbeat_body,
           (SELECT group_concat(m.name || '=' || m.state, ', ') FROM agent_modules m
             WHERE m.agent_id = a.id AND m.state NOT IN ('running', 'disabled')) AS degraded_modules
    FROM agents a
    JOIN tenants t ON t.id = a.tenant_id
    LEFT JOIN heartbeats h ON h.agent_id = a.id
    WHERE (?1 IS NULL OR a.tenant_id = ?1) AND (?2 IS NULL OR a.id = ?2)
      AND (?3 = 1 OR a.revoked_at IS NULL)
    ORDER BY a.tenant_id, a.site_id, a.hostname"#;
const SET_CHANNEL: &str = r#"UPDATE agents SET channel_override = ?2 WHERE id = ?1"#;
const REVOKE_AGENT: &str =
    r#"UPDATE agents SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL"#;
const NONCE_SWEEP: &str = r#"DELETE FROM nonces WHERE agent_id = ?1 AND seen_at < ?2"#;
const NONCE_INSERT: &str =
    r#"INSERT INTO nonces (agent_id, nonce, seen_at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING"#;
const PRUNE_NONCES: &str = r#"DELETE FROM nonces WHERE seen_at < ?1"#;
const LATEST_PROMOTION: &str = r#"SELECT bump, promoted_at FROM promotions WHERE product = ?1 AND version = ?2 ORDER BY promoted_at DESC LIMIT 1"#;
const CURRENT_STABLE: &str = r#"SELECT version FROM releases WHERE product = ?1 AND channel = 'stable' AND version <> ?2 ORDER BY published_at DESC LIMIT 1"#;
const ADD_ALLOW: &str = r#"INSERT INTO release_allows (product, version, tenant_id, site_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
       ON CONFLICT (product, version, tenant_id, site_id) DO NOTHING"#;
const REMOVE_ALLOW: &str = r#"DELETE FROM release_allows WHERE product = ?1 AND version = ?2 AND tenant_id = ?3 AND site_id = ?4"#;
const LIST_ALLOWS: &str = r#"SELECT tenant_id, site_id, created_at FROM release_allows WHERE product = ?1 AND version = ?2 ORDER BY tenant_id, site_id"#;
const IS_ALLOWED: &str = r#"SELECT 1 AS ok FROM release_allows
       WHERE product = ?1 AND version = ?2 AND tenant_id = ?3 AND site_id IN (?4, '*') LIMIT 1"#;
const ADD_PAUSE: &str = r#"INSERT INTO release_pauses (product, version, reason, created_at) VALUES (?1, ?2, ?3, ?4)
       ON CONFLICT (product, version) DO UPDATE SET reason = excluded.reason"#;
const REMOVE_PAUSE: &str = r#"DELETE FROM release_pauses WHERE product = ?1 AND version = ?2"#;
const GET_PAUSE: &str = r#"SELECT * FROM release_pauses WHERE product = ?1 AND version = ?2"#;
const ADD_HOLD: &str = r#"INSERT INTO tenant_holds (tenant_id, site_id, product, reason, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
       ON CONFLICT (tenant_id, site_id, product) DO UPDATE SET reason = excluded.reason"#;
const REMOVE_HOLD: &str =
    r#"DELETE FROM tenant_holds WHERE tenant_id = ?1 AND site_id = ?2 AND product = ?3"#;
const LIST_HOLDS: &str = r#"SELECT * FROM tenant_holds WHERE (?1 IS NULL OR tenant_id = ?1) ORDER BY tenant_id, site_id, product"#;
const IS_HELD: &str = r#"SELECT 1 AS ok FROM tenant_holds
       WHERE tenant_id = ?1 AND site_id IN (?2, '*') AND product IN (?3, '*') LIMIT 1"#;
const UPDATE_NOW_ACTIVE: &str = r#"SELECT 1 AS ok FROM commands WHERE agent_id = ?1 AND kind = 'update_now'
       AND delivered_at IS NOT NULL AND delivered_at >= ?2 AND result_at IS NULL LIMIT 1"#;
const GET_EDGE_CERT: &str = r#"SELECT * FROM edge_certs WHERE agent_id = ?1"#;
const DROP_REVOKED_NAME: &str = r#"DELETE FROM edge_certs WHERE name = ?1 AND agent_id IN (SELECT id FROM agents WHERE revoked_at IS NOT NULL)"#;
const NAME_OWNER: &str = r#"SELECT agent_id FROM edge_certs WHERE name = ?1"#;
const SAVE_REPORT: &str = r#"INSERT INTO edge_certs (agent_id, name, lan_ip, csr, spki, agent_not_after, updated_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
       ON CONFLICT(agent_id) DO UPDATE SET
         next_attempt_at = CASE WHEN edge_certs.spki <> excluded.spki OR edge_certs.name <> excluded.name THEN 0 ELSE edge_certs.next_attempt_at END,
         dns_ip = CASE WHEN edge_certs.name <> excluded.name THEN NULL ELSE edge_certs.dns_ip END,
         cert_pem = CASE WHEN edge_certs.name <> excluded.name THEN NULL ELSE edge_certs.cert_pem END,
         name = excluded.name, lan_ip = excluded.lan_ip, csr = excluded.csr, spki = excluded.spki,
         agent_not_after = excluded.agent_not_after, updated_at = excluded.updated_at"#;
const SET_DNS_IP: &str = r#"UPDATE edge_certs SET dns_ip = ?2 WHERE agent_id = ?1"#;
const SAVE_CERT: &str = r#"UPDATE edge_certs SET cert_pem = ?2, cert_spki = ?3, not_after = ?4, command_id = NULL, last_error = NULL, next_attempt_at = 0 WHERE agent_id = ?1"#;
const SET_COMMAND: &str = r#"UPDATE edge_certs SET command_id = ?2 WHERE agent_id = ?1"#;
const SET_ERROR: &str =
    r#"UPDATE edge_certs SET last_error = ?2, next_attempt_at = ?3 WHERE agent_id = ?1"#;
const LIVE_EDGE_CERTS: &str = r#"SELECT e.* FROM edge_certs e JOIN agents a ON a.id = e.agent_id WHERE a.revoked_at IS NULL ORDER BY e.not_after IS NOT NULL, e.not_after"#;
const LATEST_SNAPSHOTS: &str = r#"SELECT s.* FROM schema_snapshots s
               WHERE s.id = (SELECT id FROM schema_snapshots WHERE agent_id = s.agent_id AND db_name = s.db_name
                             ORDER BY last_seen DESC, id DESC LIMIT 1) {filter}
               ORDER BY s.agent_id, s.db_name"#;

/// The statement rounds of op `name`: one round per entry (one statement runs alone, several as a D1 batch).
pub(super) fn stages<'x>(
    name: &str,
    args: &[Arg<'x>],
    a: &dyn Fn(usize) -> Arg<'x>,
) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        "insertAudit" => vec![one(
            Mode::First,
            INSERT_AUDIT,
            vec![
                num(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                opt_text(a(4)),
            ],
        )],
        "finishAudit" => vec![one(
            Mode::Run,
            FINISH_AUDIT,
            vec![num(a(0)), num(a(1)), opt_text(a(2))],
        )],
        "listAudit" => vec![one(
            Mode::All,
            LIST_AUDIT,
            vec![
                opt_num(a(0)),
                opt_text(a(1)),
                opt_text(a(2)),
                num(a(3)),
                opt_text(a(4)),
            ],
        )],
        // one statement per snapshot, always a D1 batch (also for none or one: see `forced_batch`); 12 arguments each
        "saveSnapshots" => vec![
            args.chunks(12)
                .map(|r| {
                    let g = |i: usize| r.get(i).copied().unwrap_or(Arg::Null);
                    let params = vec![
                        text(g(0)),
                        text(g(1)),
                        text(g(2)),
                        text(g(3)),
                        text(g(4)),
                        text(g(5)),
                        text(g(6)),
                        text(g(7)),
                        num(g(8)),
                        num(g(9)),
                        text(g(10)),
                        num(g(11)),
                    ];
                    Stmt {
                        mode: Mode::Run,
                        sql: SAVE_SNAPSHOT.into(),
                        params,
                    }
                })
                .collect(),
        ],
        // a missing or empty agent id lists every agent (JS truthiness)
        "listSnapshots" if matches!(a(0), Arg::Null | Arg::S("")) => {
            vec![one(Mode::All, LIST_SNAPSHOTS, vec![])]
        }
        "listSnapshots" => vec![one(Mode::All, LIST_SNAPSHOTS_OF, vec![text(a(0))])],
        "getSnapshot" => vec![one(Mode::First, GET_SNAPSHOT, vec![text(a(0))])],
        "latestPerDatabase" => {
            let filter = if args.is_empty() {
                String::new()
            } else {
                let marks: Vec<String> = (1..=args.len()).map(|i| format!("?{i}")).collect();
                format!("AND s.agent_id IN ({})", marks.join(","))
            };
            vec![vec![Stmt {
                mode: Mode::All,
                sql: LATEST_SNAPSHOTS.replace("{filter}", &filter).into(),
                params: args.iter().map(|s| text(*s)).collect(),
            }]]
        }
        "insertDiagnostics" => vec![one(
            Mode::Run,
            INSERT_DIAG,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                text(a(4)),
                num(a(5)),
                text(a(6)),
                text(a(7)),
                text(a(8)),
                num(a(9)),
            ],
        )],
        "diagnosticsForCommand" => vec![one(Mode::First, DIAG_FOR_COMMAND, vec![text(a(0))])],
        "countDiagnosticsSince" => vec![one(Mode::First, COUNT_DIAG, vec![text(a(0)), num(a(1))])],
        "listDiagnostics" => vec![one(
            Mode::All,
            LIST_DIAG,
            vec![opt_text(a(0)), opt_text(a(1)), num(a(2))],
        )],
        "getDiagnostics" => vec![one(Mode::First, GET_DIAG, vec![text(a(0))])],
        "insertBench" => vec![one(
            Mode::Run,
            INSERT_BENCH,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                text(a(4)),
                text(a(5)),
                num(a(6)),
                num(a(7)),
                num(a(8)),
            ],
        )],
        "takeFetch" => vec![one(Mode::All, TAKE_FETCH, vec![text(a(0)), num(a(1))])],
        "listBench" => vec![one(Mode::All, LIST_BENCH, vec![])],
        "revokeBench" => vec![vec![
            Stmt {
                mode: Mode::Run,
                sql: REVOKE_BUNDLE.into(),
                params: vec![text(a(0)), num(a(1))],
            },
            Stmt {
                mode: Mode::Run,
                sql: REVOKE_BUNDLE_CODE.into(),
                params: vec![text(a(0)), num(a(1))],
            },
        ]],
        "getAgent" => vec![one(Mode::First, GET_AGENT, vec![text(a(0))])],
        "getTenantDemo" => vec![one(Mode::First, TENANT_DEMO, vec![text(a(0))])],
        "listAgents" => vec![one(
            Mode::All,
            LIST_AGENTS,
            vec![opt_text(a(0)), opt_text(a(1)), num(a(2))],
        )],
        "setChannelOverride" => vec![one(
            Mode::Run,
            SET_CHANNEL,
            vec![text(a(0)), opt_text(a(1))],
        )],
        "revokeAgent" => vec![one(Mode::Run, REVOKE_AGENT, vec![text(a(0)), num(a(1))])],
        "recordNonce" => {
            let before = js_to_number(arg_str(a(2))) - js_to_number(arg_str(a(3)));
            vec![vec![
                Stmt {
                    mode: Mode::Run,
                    sql: NONCE_SWEEP.into(),
                    params: vec![text(a(0)), num(&js_num_str(before))],
                },
                Stmt {
                    mode: Mode::Run,
                    sql: NONCE_INSERT.into(),
                    params: vec![text(a(0)), text(a(1)), num(a(2))],
                },
            ]]
        }
        "pruneNonces" => vec![one(Mode::Run, PRUNE_NONCES, vec![num(a(0))])],
        "latestPromotion" => vec![one(
            Mode::First,
            LATEST_PROMOTION,
            vec![text(a(0)), text(a(1))],
        )],
        "currentStable" => vec![one(
            Mode::First,
            CURRENT_STABLE,
            vec![text(a(0)), text(a(1))],
        )],
        "addAllow" => vec![one(
            Mode::Run,
            ADD_ALLOW,
            vec![text(a(0)), text(a(1)), text(a(2)), text(a(3)), num(a(4))],
        )],
        "removeAllow" => vec![one(
            Mode::Run,
            REMOVE_ALLOW,
            vec![text(a(0)), text(a(1)), text(a(2)), text(a(3))],
        )],
        "listAllows" => vec![one(Mode::All, LIST_ALLOWS, vec![text(a(0)), text(a(1))])],
        "isAllowed" => vec![one(
            Mode::First,
            IS_ALLOWED,
            vec![text(a(0)), text(a(1)), text(a(2)), text(a(3))],
        )],
        "addPause" => vec![one(
            Mode::Run,
            ADD_PAUSE,
            vec![text(a(0)), text(a(1)), opt_text(a(2)), num(a(3))],
        )],
        "removePause" => vec![one(Mode::Run, REMOVE_PAUSE, vec![text(a(0)), text(a(1))])],
        "getPause" => vec![one(Mode::First, GET_PAUSE, vec![text(a(0)), text(a(1))])],
        "addHold" => vec![one(
            Mode::Run,
            ADD_HOLD,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                opt_text(a(3)),
                num(a(4)),
            ],
        )],
        "removeHold" => vec![one(
            Mode::Run,
            REMOVE_HOLD,
            vec![text(a(0)), text(a(1)), text(a(2))],
        )],
        "listHolds" => vec![one(Mode::All, LIST_HOLDS, vec![opt_text(a(0))])],
        "isHeld" => vec![one(
            Mode::First,
            IS_HELD,
            vec![text(a(0)), text(a(1)), text(a(2))],
        )],
        "updateNowActive" => vec![one(Mode::First, UPDATE_NOW_ACTIVE, vec![text(a(0)), num(a(1))])],
        "getEdgeCert" => vec![one(Mode::First, GET_EDGE_CERT, vec![text(a(0))])],
        // two separate D1 calls, like the TypeScript: drop revoked holders of the name, then read the owner
        "nameOwner" => vec![
            one(Mode::Run, DROP_REVOKED_NAME, vec![text(a(0))]),
            one(Mode::First, NAME_OWNER, vec![text(a(0))]),
        ],
        "saveReport" => vec![one(
            Mode::Run,
            SAVE_REPORT,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                text(a(4)),
                opt_num(a(5)),
                num(a(6)),
            ],
        )],
        "setDnsIp" => vec![one(Mode::Run, SET_DNS_IP, vec![text(a(0)), text(a(1))])],
        "saveCert" => vec![one(
            Mode::Run,
            SAVE_CERT,
            vec![text(a(0)), text(a(1)), text(a(2)), num(a(3))],
        )],
        "setCommand" => vec![one(Mode::Run, SET_COMMAND, vec![text(a(0)), text(a(1))])],
        "setError" => vec![one(
            Mode::Run,
            SET_ERROR,
            vec![text(a(0)), text(a(1)), num(a(2))],
        )],
        "liveEdgeCerts" => vec![one(Mode::All, LIVE_EDGE_CERTS, vec![])],
        _ => return None,
    })
}

/// Whether op `name` always runs its statements as one D1 batch, even for none or one (the TypeScript called db.batch).
pub(super) fn forced_batch(name: &str) -> bool {
    name == "saveSnapshots"
}

fn yes(b: bool) -> Result<String, &'static str> {
    Ok(if b { "1" } else { "0" }.into())
}

/// The final answer of an op of this module (`None`: not one of its value-returning ops, void ops answer nothing).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "insertAudit" => super::column_num(r0, "id").ok_or("admin_audit insert returned no id"),
        "countDiagnosticsSince" => Ok(super::column_num(r0, "n").unwrap_or_else(|| "0".into())),
        "getTenantDemo" => yes(super::column_num(r0, "demo").as_deref() == Some("1")),
        // a row (or none) is the answer
        "isAllowed" | "isHeld" | "diagnosticsForCommand" | "updateNowActive" => yes(r0 != "null"),
        // changed rows > 0
        "removeAllow" | "removePause" | "removeHold" => yes(r0 != "0"),
        // changed rows === 1
        "setChannelOverride" | "revokeAgent" | "revokeBench" => yes(r0 == "1"),
        "recordNonce" => yes(results.get(1).copied() == Some("1")),
        "nameOwner" => Ok(results.get(1).copied().unwrap_or("null").into()),
        // rows, a row or the changed-row count as the host gave them
        "listAudit" | "listSnapshots" | "getSnapshot" | "latestPerDatabase" | "listDiagnostics"
        | "getDiagnostics" | "takeFetch" | "listBench" | "getAgent" | "listAgents"
        | "latestPromotion" | "currentStable" | "listAllows" | "getPause" | "listHolds"
        | "getEdgeCert" | "liveEdgeCerts" | "pruneNonces" => Ok(r0.into()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Arg, Mode, Param, Step, run, run_plain as run_s, step, step_args};

    #[test]
    fn null_arguments_bind_as_null() {
        let Some(Step::Need(s)) = step_args(
            "listAudit",
            &[Arg::S("5"), Arg::Null, Arg::Null, Arg::S("10"), Arg::Null],
            &[],
        ) else {
            panic!("listAudit asks for one statement");
        };
        assert_eq!(s[0].mode, Mode::All);
        assert_eq!(
            s[0].params,
            vec![
                Param::Num("5".into()),
                Param::Null,
                Param::Null,
                Param::Num("10".into()),
                Param::Null
            ]
        );
        let wire = run(&["finishAudit", "3", "s7", "s500", "z"]);
        assert!(wire.ends_with("\"p\":[7,500,null]}]"), "{wire}");
    }

    #[test]
    fn snapshots_always_batch_even_empty() {
        assert_eq!(run_s(&["saveSnapshots", "0"]), "B\n[]");
        // the host answers an empty batch with one empty result, then the op is done
        assert_eq!(run_s(&["saveSnapshots", "0", ""]), "D\n");
        let row = ["i", "a", "t", "s", "d", "h", "v", "av", "1", "2", "{}", "9"];
        let mut args = vec!["saveSnapshots", "12"];
        args.extend(row);
        let wire = run_s(&args);
        assert!(wire.starts_with("B\n[{\"m\":\"run\""), "{wire}");
        args.push("1");
        assert_eq!(run_s(&args), "D\n");
        // two rows: two statements, two results
        let mut two = vec!["saveSnapshots", "24"];
        two.extend(row);
        two.extend(row);
        assert!(run_s(&two).starts_with("B\n"));
        two.extend(["1", "1"]);
        assert_eq!(run_s(&two), "D\n");
    }

    #[test]
    fn name_owner_is_two_rounds() {
        let Some(Step::Need(first)) = step("nameOwner", &["n"], &[]) else {
            panic!("round one")
        };
        assert_eq!((first.len(), first[0].mode), (1, Mode::Run));
        let Some(Step::Need(second)) = step("nameOwner", &["n"], &["0"]) else {
            panic!("round two")
        };
        assert_eq!((second.len(), second[0].mode), (1, Mode::First));
        assert_eq!(
            step("nameOwner", &["n"], &["0", "{\"agent_id\":\"a\"}"]),
            Some(Step::Done("{\"agent_id\":\"a\"}".into()))
        );
    }

    #[test]
    fn latest_per_database_numbers_its_placeholders() {
        let Some(Step::Need(s)) = step("latestPerDatabase", &["a", "b"], &[]) else {
            panic!("one statement")
        };
        assert!(s[0].sql.contains("AND s.agent_id IN (?1,?2)"));
        assert_eq!(s[0].params.len(), 2);
        let Some(Step::Need(none)) = step("latestPerDatabase", &[], &[]) else {
            panic!("one statement")
        };
        assert!(!none[0].sql.contains("IN ("));
    }

    #[test]
    fn answers_of_flag_ops() {
        let done = |n: &str, a: &[&str], r: &[&str]| step(n, a, r);
        let d = |s: &str| Some(Step::Done(s.into()));
        assert_eq!(
            done("recordNonce", &["a", "n", "10", "5"], &["0", "1"]),
            d("1")
        );
        assert_eq!(
            done("recordNonce", &["a", "n", "10", "5"], &["3", "0"]),
            d("0")
        );
        assert_eq!(done("removeHold", &["t", "s", "p"], &["2"]), d("1"));
        assert_eq!(done("removeHold", &["t", "s", "p"], &["0"]), d("0"));
        assert_eq!(done("getTenantDemo", &["t"], &["{\"demo\":1}"]), d("1"));
        assert_eq!(done("getTenantDemo", &["t"], &["null"]), d("0"));
        assert_eq!(
            done("countDiagnosticsSince", &["a", "1"], &["null"]),
            d("0")
        );
        assert_eq!(
            step_args(
                "insertAudit",
                &[
                    Arg::S("1"),
                    Arg::S("a"),
                    Arg::S("m"),
                    Arg::S("p"),
                    Arg::Null
                ],
                &["null"]
            ),
            Some(Step::Fail("admin_audit insert returned no id".into()))
        );
    }
}
