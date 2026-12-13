//! RT-3142: `srCI_PosCheckSignature` (op `folio.pos-signature`) against a real SQL Server. Env-gated like
//! `sql_live.rs`: `ARRIVAL_AGENT_TEST_SQL` is a sysadmin connection string to a throwaway server (it drops and
//! recreates SMILE_FO and SMILE_PICTURE). Three cases: the table is absent, an unsigned check, a signed check.

use dl_agent_arrival::agent::installer;
use dl_agent_arrival::agent::tds;

const ENV: &str = "ARRIVAL_AGENT_TEST_SQL";
const PROC: &str = "CREATE PROCEDURE dbo.srCI_PosCheckSignature";

fn rows(conn: &mut dl_tds::Client, check: &str) -> Vec<String> {
    let r = conn
        .query(
            &format!("EXEC dbo.srCI_PosCheckSignature @CheckNo = '{check}'"),
            &[],
        )
        .expect("the procedure never errors");
    r.rows()
        .iter()
        .map(|row| match row.values().first() {
            Some(dl_tds::Value::String(s)) => s.clone(),
            other => panic!("SignatureHex: {other:?}"),
        })
        .collect()
}

#[test]
fn pos_signature_answers_the_image_or_an_empty_set() {
    let Some(server) = std::env::var(ENV)
        .ok()
        .map(|s| s.trim().trim_end_matches(';').to_string())
        .filter(|s| !s.is_empty())
    else {
        eprintln!("{ENV} not set: live SQL checks skipped");
        return;
    };
    let mut sa = tds::connect(&server, Some("master")).expect("connect as sysadmin");
    for db in ["SMILE_FO", "SMILE_PICTURE"] {
        sa.batch(&format!(
            "IF DB_ID('{db}') IS NOT NULL BEGIN ALTER DATABASE {db} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {db}; END; CREATE DATABASE {db};"
        ))
        .expect("create the database");
    }
    let create = installer::bundle()
        .batches
        .iter()
        .find(|b| b.sql.contains(PROC))
        .expect("the procedure is in the bundle")
        .sql
        .clone();
    let mut fo = tds::connect(&server, Some("SMILE_FO")).expect("connect to SMILE_FO");
    fo.batch(&create).expect("install the procedure");

    // 1. SMILE_PICTURE has no PointOfSaleSignature table: an empty set, not an error.
    assert!(rows(&mut fo, "1001").is_empty());

    // 2. The table exists: a signed check answers its image as hex, an unsigned one (no row, NULL or empty image) nothing.
    let mut pic = tds::connect(&server, Some("SMILE_PICTURE")).expect("connect to SMILE_PICTURE");
    pic.batch(
        "CREATE TABLE dbo.PointOfSaleSignature (CheckNo VARCHAR(30), RVCNo INT, POSGuestCheck IMAGE NULL, POSGuestCheckPath VARCHAR(200) NULL, POSGuestCheckDate DATETIME NULL);
         INSERT dbo.PointOfSaleSignature VALUES ('1001', 1, 0x0102FF, NULL, '2026-12-01');
         INSERT dbo.PointOfSaleSignature VALUES ('1001', 1, 0xAABB, NULL, '2026-12-02');
         INSERT dbo.PointOfSaleSignature VALUES ('1002', 1, NULL, NULL, '2026-12-01');
         INSERT dbo.PointOfSaleSignature VALUES ('1004', 1, 0x, NULL, '2026-12-01');",
    )
    .expect("seed the signatures");
    assert_eq!(
        rows(&mut fo, "1001"),
        vec!["AABB".to_string()],
        "the newest image of a signed check"
    );
    assert!(rows(&mut fo, "1002").is_empty(), "NULL image");
    assert!(rows(&mut fo, "1003").is_empty(), "no row");
    assert!(rows(&mut fo, "1004").is_empty(), "empty image");
    assert!(
        rows(&mut fo, "10x4").is_empty(),
        "a non-numeric check number"
    );
}
