//! Host-IO ops of the enroll codes repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17d.json`).

use super::{Arg, Mode, Stmt, num, one, opt_text, text};

const INSERT_CODE: &str = r#"INSERT INTO enroll_codes (id, code_hash, tenant_id, site_id, created_at, expires_at, config, minted_by)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#;
const CODE_BY_HASH: &str = r#"SELECT * FROM enroll_codes WHERE code_hash = ?1"#;
const CODE_BY_ID: &str = r#"SELECT * FROM enroll_codes WHERE id = ?1"#;
const CLAIM_CODE: &str = r#"UPDATE enroll_codes SET used_at = ?1, used_by_agent = ?2
         WHERE id = ?3 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1"#;
const CREATE_AGENT: &str = r#"INSERT INTO agents (id, tenant_id, site_id, public_key, hostname, os, arch, version, modules,
                             heartbeat_seconds, enrolled_at)
         SELECT ?1, tenant_id, site_id, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
         FROM enroll_codes WHERE id = ?10 AND used_by_agent = ?1"#;
const SEED_CONFIG: &str = r#"INSERT INTO configs (agent_id, version, body, updated_at)
         SELECT ?1, 1, config, ?2 FROM enroll_codes WHERE id = ?3 AND used_by_agent = ?1 AND config IS NOT NULL"#;
const LINK_PRODUCT: &str = r#"INSERT INTO product_links (product, external_id, tenant_id, agent_id, site_id, created_at)
         SELECT minted_by, substr(tenant_id, length(minted_by) + 2), tenant_id, ?1, site_id, ?2
         FROM enroll_codes
         WHERE id = ?3 AND used_by_agent = ?1 AND minted_by IS NOT NULL
           AND substr(tenant_id, 1, length(minted_by) + 1) = minted_by || '-'
           AND length(tenant_id) > length(minted_by) + 1
         ON CONFLICT (product, external_id) DO UPDATE SET tenant_id = excluded.tenant_id,
           agent_id = excluded.agent_id, site_id = excluded.site_id, created_at = excluded.created_at"#;
const LIST_CODES: &str = r#"SELECT id, tenant_id, site_id, created_at, expires_at, used_at, used_by_agent, revoked_at, minted_by
               FROM enroll_codes WHERE (?1 IS NULL OR tenant_id = ?1) ORDER BY created_at DESC LIMIT 500"#;
const REVOKE_CODE: &str = r#"UPDATE enroll_codes SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL AND used_at IS NULL"#;

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    let run = |sql: &'static str, params| Stmt {
        mode: Mode::Run,
        sql: sql.into(),
        params,
    };
    Some(match name {
        "insertCode" => vec![one(
            Mode::Run,
            INSERT_CODE,
            vec![
                text(a(0)),
                text(a(1)),
                text(a(2)),
                text(a(3)),
                num(a(4)),
                num(a(5)),
                opt_text(a(6)),
                opt_text(a(7)),
            ],
        )],
        "findCodeByHash" => vec![one(Mode::First, CODE_BY_HASH, vec![text(a(0))])],
        "findCodeById" => vec![one(Mode::First, CODE_BY_ID, vec![text(a(0))])],
        // args: code id, agent id, public key, hostname, os, arch, version, modules JSON, heartbeat seconds, now; one D1 batch
        "claimCodeAndCreateAgent" => vec![vec![
            run(CLAIM_CODE, vec![num(a(9)), text(a(1)), text(a(0))]),
            run(
                CREATE_AGENT,
                vec![
                    text(a(1)),
                    text(a(2)),
                    text(a(3)),
                    text(a(4)),
                    text(a(5)),
                    text(a(6)),
                    text(a(7)),
                    num(a(8)),
                    num(a(9)),
                    text(a(0)),
                ],
            ),
            run(SEED_CONFIG, vec![text(a(1)), num(a(9)), text(a(0))]),
            run(LINK_PRODUCT, vec![text(a(1)), num(a(9)), text(a(0))]),
        ]],
        "listCodes" => vec![one(Mode::All, LIST_CODES, vec![opt_text(a(0))])],
        "revokeCode" => vec![one(Mode::Run, REVOKE_CODE, vec![text(a(0)), num(a(1))])],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    let r0 = results.first().copied().unwrap_or("");
    Some(match name {
        "findCodeByHash" | "findCodeById" | "listCodes" => Ok(r0.into()),
        // changed rows === 1 (of the claim statement, the first of the batch)
        "claimCodeAndCreateAgent" | "revokeCode" => Ok(if r0 == "1" { "1" } else { "0" }.into()),
        _ => return None,
    })
}
