//! Host-IO ops of the reports repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17c.json`).

use super::{Arg, Mode, Stmt, num, one, opt_text, text};

const UPSERT_REPORT: &str = r#"INSERT INTO reports (agent_id, fingerprint, tenant_id, severity, module, code, command, message, context,
                              first_seen, last_seen, count, agent_version, os, hostname,
                              received_first_at, received_last_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)
         ON CONFLICT (agent_id, fingerprint) DO UPDATE SET
           count = reports.count + excluded.count,
           last_seen = MAX(reports.last_seen, excluded.last_seen),
           severity = excluded.severity, module = excluded.module, code = excluded.code,
           command = excluded.command,
           message = excluded.message, context = excluded.context,
           agent_version = excluded.agent_version, os = excluded.os, hostname = excluded.hostname,
           received_last_at = excluded.received_last_at"#;
const UPSERT_REPORT_VERSION: &str = r#"INSERT INTO report_versions (fingerprint, version, severity, first_received_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (fingerprint, version) DO UPDATE SET severity = CASE
           WHEN instr('info,warning,error,critical', excluded.severity) > instr('info,warning,error,critical', report_versions.severity)
           THEN excluded.severity ELSE report_versions.severity END"#;
const LIST_REPORTS: &str = r#"SELECT * FROM reports
    WHERE (?1 IS NULL OR tenant_id = ?1) AND (?2 IS NULL OR severity = ?2)
      AND (?3 IS NULL OR fingerprint = ?3) AND (?4 IS NULL OR agent_version = ?4)
    ORDER BY received_last_at DESC LIMIT ?5"#;

/// Arguments per report after the three leading ones.
const PER_REPORT: usize = 13;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(
    name: &str,
    args: &[Arg<'x>],
    a: &dyn Fn(usize) -> Arg<'x>,
) -> Option<Vec<Vec<Stmt>>> {
    Some(match name {
        // args: agent, tenant, now, then per report: fingerprint, severity, module, code, command, message, context JSON,
        // first seen, last seen, count, agent version, os|null, hostname|null; two statements each, one D1 batch
        "upsertReports" => vec![
            args.get(3..)
                .unwrap_or(&[])
                .chunks(PER_REPORT)
                .flat_map(|r| {
                    let g = |i: usize| r.get(i).copied().unwrap_or(Arg::Null);
                    [
                        Stmt {
                            mode: Mode::Run,
                            sql: UPSERT_REPORT.into(),
                            params: vec![
                                text(a(0)),
                                text(g(0)),
                                text(a(1)),
                                text(g(1)),
                                text(g(2)),
                                text(g(3)),
                                text(g(4)),
                                text(g(5)),
                                text(g(6)),
                                num(g(7)),
                                num(g(8)),
                                num(g(9)),
                                text(g(10)),
                                opt_text(g(11)),
                                opt_text(g(12)),
                                num(a(2)),
                            ],
                        },
                        Stmt {
                            mode: Mode::Run,
                            sql: UPSERT_REPORT_VERSION.into(),
                            params: vec![text(g(0)), text(g(10)), text(g(1)), num(a(2))],
                        },
                    ]
                })
                .collect(),
        ],
        "listReports" => vec![one(
            Mode::All,
            LIST_REPORTS,
            vec![
                opt_text(a(0)),
                opt_text(a(1)),
                opt_text(a(2)),
                opt_text(a(3)),
                num(a(4)),
            ],
        )],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    match name {
        "listReports" => Some(Ok(results.first().copied().unwrap_or("").into())),
        _ => None,
    }
}
