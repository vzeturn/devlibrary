//! Host-IO ops of the product links repo (RT-3590 slice 17), SQL byte-identical to the TypeScript it replaces
//! (differential golden: `test/golden/hostIoRepo17f.json`).

use super::{Arg, Mode, Stmt, num, one, opt_text, text};

const LIST_LINKS: &str = r#"SELECT * FROM product_links
               WHERE (?1 IS NULL OR tenant_id = ?1) AND (?2 IS NULL OR agent_id = ?2)
               ORDER BY agent_id, product, external_id"#;
const ATTACH_CLAIM: &str = r#"UPDATE enroll_codes SET used_at = ?1, used_by_agent = ?2
           WHERE id = ?3 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1
             AND COALESCE((SELECT version FROM configs WHERE agent_id = ?2), 0) = ?4"#;
const ATTACH_CONFIG: &str = r#"INSERT INTO configs (agent_id, version, body, updated_at)
           SELECT ?1, 1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM enroll_codes WHERE id = ?4 AND used_by_agent = ?1)
           ON CONFLICT (agent_id) DO UPDATE SET version = configs.version + 1, body = excluded.body,
             updated_at = excluded.updated_at
             WHERE configs.version = ?5
           RETURNING version"#;
const ATTACH_LINK: &str = r#"INSERT INTO product_links (product, external_id, tenant_id, agent_id, site_id, created_at)
           SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM enroll_codes WHERE id = ?7 AND used_by_agent = ?4)
           ON CONFLICT (product, external_id) DO UPDATE SET tenant_id = excluded.tenant_id,
             site_id = excluded.site_id, agent_id = excluded.agent_id,
             created_at = CASE WHEN product_links.agent_id = excluded.agent_id
                               THEN product_links.created_at ELSE excluded.created_at END"#;
const UPSERT_LINK: &str = r#"INSERT INTO product_links (product, external_id, tenant_id, agent_id, site_id, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6)
       ON CONFLICT (product, external_id) DO UPDATE SET tenant_id = excluded.tenant_id,
         site_id = excluded.site_id, agent_id = excluded.agent_id,
         created_at = CASE WHEN product_links.agent_id = excluded.agent_id
                           THEN product_links.created_at ELSE excluded.created_at END"#;
const DROP_OTHER_LINKS: &str =
    r#"DELETE FROM product_links WHERE agent_id = ?1 AND product = ?2 AND external_id <> ?3"#;

/// Ops that always run as one D1 batch, also for a single statement (the TypeScript called db.batch).
pub(super) fn forced_batch(name: &str) -> bool {
    name == "writeAttach"
}

/// The statement rounds of op `name` (`None`: not an op of this module).
pub(super) fn stages<'x>(name: &str, a: &dyn Fn(usize) -> Arg<'x>) -> Option<Vec<Vec<Stmt>>> {
    let st = |mode, sql: &'static str, params| Stmt {
        mode,
        sql: sql.into(),
        params,
    };
    Some(match name {
        "listProductLinks" => vec![one(
            Mode::All,
            LIST_LINKS,
            vec![opt_text(a(0)), opt_text(a(1))],
        )],
        // args: code id, agent id, claim ("1"/"0"), expected config version, merged body|null, link product|null,
        // link external id, link tenant, link site|null, now; the answer is the JSON array of the statement results
        "writeAttach" => {
            let mut v = vec![];
            if a(2) == Arg::S("1") {
                v.push(st(
                    Mode::Run,
                    ATTACH_CLAIM,
                    vec![num(a(9)), text(a(1)), text(a(0)), num(a(3))],
                ));
            }
            if a(4) != Arg::Null {
                v.push(st(
                    Mode::All,
                    ATTACH_CONFIG,
                    vec![text(a(1)), text(a(4)), num(a(9)), text(a(0)), num(a(3))],
                ));
            }
            if a(5) != Arg::Null {
                v.push(st(
                    Mode::Run,
                    ATTACH_LINK,
                    vec![
                        text(a(5)),
                        text(a(6)),
                        text(a(7)),
                        text(a(1)),
                        opt_text(a(8)),
                        num(a(9)),
                        text(a(0)),
                    ],
                ));
            }
            vec![v]
        }
        // args: product, external id, tenant, agent, site|null, now, replace others ("1"/"0")
        "upsertProductLink" => {
            let upsert = st(
                Mode::Run,
                UPSERT_LINK,
                vec![
                    text(a(0)),
                    text(a(1)),
                    text(a(2)),
                    text(a(3)),
                    opt_text(a(4)),
                    num(a(5)),
                ],
            );
            if a(6) == Arg::S("1") {
                // the upsert goes first (the TypeScript prepared it first); the two touch disjoint rows (the drop keeps this external id)
                vec![vec![
                    upsert,
                    st(
                        Mode::Run,
                        DROP_OTHER_LINKS,
                        vec![text(a(3)), text(a(0)), text(a(1))],
                    ),
                ]]
            } else {
                vec![vec![upsert]]
            }
        }
        "deleteProductLinks" => vec![vec![st(
            Mode::Run,
            "DELETE FROM product_links WHERE agent_id = ?1 AND product = ?2",
            vec![text(a(0)), text(a(1))],
        )]],
        _ => return None,
    })
}

/// The final answer of an op of this module (`None`: a void op).
pub(super) fn finish(name: &str, results: &[&str]) -> Option<Result<String, &'static str>> {
    match name {
        "listProductLinks" => Some(Ok(results.first().copied().unwrap_or("").into())),
        "writeAttach" => Some(Ok(format!("[{}]", results.join(",")))),
        _ => None,
    }
}
