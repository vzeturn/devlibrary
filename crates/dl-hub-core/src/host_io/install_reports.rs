//! Host-IO ops of the install reports repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17g.json`).

use super::{Arg, Mode, Stmt, num, one, opt_num, opt_text, text};

const BUMP_RATE: &str = r#"INSERT INTO install_report_rate (ip_hash, bucket, n) VALUES (?1, ?2, 1)
       ON CONFLICT (ip_hash, bucket) DO UPDATE SET n = n + 1 RETURNING n"#;
const PRUNE_RATE: &str = r#"DELETE FROM install_report_rate WHERE bucket < ?1"#;
const INSERT_REPORT: &str = r#"INSERT INTO install_reports (id, received_at, install_id, outcome, step, exit_code, error, fingerprint, old_version, new_version,
                                    channel, target, os, ps_version, tenant_id, site_id, log_tail, ip_hash)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"#;
const UPSERT_FAILURE: &str = r#"INSERT INTO install_failures (fingerprint, step, error, first_seen, last_seen, count, last_tenant, last_version)
       VALUES (?1, ?2, ?3, ?4, ?4, 1, ?5, ?6)
       ON CONFLICT (fingerprint) DO UPDATE SET count = count + 1, last_seen = excluded.last_seen,
         last_tenant = COALESCE(excluded.last_tenant, install_failures.last_tenant), last_version = excluded.last_version
       RETURNING count"#;
const MARK_NOTIFIED: &str =
    r#"UPDATE install_failures SET rt_notified_count = ?1 WHERE fingerprint = ?2"#;
const LIST_REPORTS: &str = r#"SELECT id, received_at, install_id, outcome, step, exit_code, error, fingerprint, old_version, new_version, channel, target, os,
              ps_version, tenant_id, site_id, log_tail
       FROM install_reports
       WHERE (?1 IS NULL OR tenant_id = ?1) AND (?2 IS NULL OR received_at >= ?2) AND (?3 IS NULL OR outcome = ?3)
         AND (?4 IS NULL OR fingerprint = ?4)
       ORDER BY received_at DESC LIMIT ?5"#;
const LIST_FAILURES: &str = r#"SELECT * FROM install_failures WHERE (?1 IS NULL OR last_seen >= ?1) ORDER BY last_seen DESC LIMIT ?2"#;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        "bumpRate" => vec![one(Mode::First, BUMP_RATE, vec![text(a(0)), num(a(1))])],
        "pruneRate" => vec![one(Mode::Run, PRUNE_RATE, vec![num(a(0))])],
        // args: failure ("1"/"0"), id, now, install id, outcome, step, exit code, error, fingerprint, old version, new version,
        // channel, target, os, ps version, tenant|null, site|null, log tail, ip hash, normalized error, last version.
        // The report is stored first; a failure then upserts its fingerprint in a second D1 call (like the TypeScript).
        "storeInstallReport" => {
            let insert = one(
                Mode::Run,
                INSERT_REPORT,
                vec![
                    text(a(1)),
                    num(a(2)),
                    text(a(3)),
                    text(a(4)),
                    text(a(5)),
                    num(a(6)),
                    text(a(7)),
                    text(a(8)),
                    text(a(9)),
                    text(a(10)),
                    text(a(11)),
                    text(a(12)),
                    text(a(13)),
                    text(a(14)),
                    opt_text(a(15)),
                    opt_text(a(16)),
                    text(a(17)),
                    text(a(18)),
                ],
            );
            if a(0) == Arg::S("1") {
                let upsert = one(
                    Mode::First,
                    UPSERT_FAILURE,
                    vec![
                        text(a(8)),
                        text(a(5)),
                        text(a(19)),
                        num(a(2)),
                        opt_text(a(15)),
                        text(a(20)),
                    ],
                );
                vec![insert, upsert]
            } else {
                vec![insert]
            }
        }
        // args: count, fingerprint
        "markRtNotified" => vec![one(Mode::Run, MARK_NOTIFIED, vec![num(a(0)), text(a(1))])],
        "listInstallReports" => vec![one(
            Mode::All,
            LIST_REPORTS,
            vec![
                opt_text(a(0)),
                opt_num(a(1)),
                opt_text(a(2)),
                opt_text(a(3)),
                num(a(4)),
            ],
        )],
        "listInstallFailures" => vec![one(
            Mode::All,
            LIST_FAILURES,
            vec![opt_num(a(0)), num(a(1))],
        )],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "bumpRate" | "listInstallReports" | "listInstallFailures" => Ok(r0.into()),
        // the fingerprint row of a failure (its second statement), else none
        "storeInstallReport" => Ok(results.get(1).copied().unwrap_or("null").into()),
        _ => return None,
    })
}
