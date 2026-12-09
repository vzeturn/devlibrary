//! SQL Server 2008 / 2008 R2 (major 10) compatibility guard: the enroll bootstrap scripts and the
//! bootstrap probes must not use T-SQL that only exists from SQL Server 2012 on (the agent preflight
//! accepts major 10 since the An Lam SQL 2008 R2 backport). A new script that needs one of these fails
//! here, not on a customer's old server.

use std::fs;
use std::path::Path;

/// 2012+ (or later) only constructs, as uppercase needles over comment-stripped, uppercased SQL.
const BANNED: &[&str] = &[
    "ALTER ROLE",
    "IS_ROLEMEMBER",
    "TRY_CAST(",
    "TRY_CONVERT(",
    "TRY_PARSE(",
    "THROW",
    "CONCAT(",
    "CONCAT_WS(",
    "IIF(",
    "CHOOSE(",
    "FORMAT(",
    "EOMONTH(",
    "DATEFROMPARTS(",
    "DATETIMEFROMPARTS(",
    "PARSE(",
    "STRING_SPLIT(",
    "STRING_AGG(",
    "NEXT VALUE FOR",
    "CREATE SEQUENCE",
    "OFFSET ",
    "ROWS ONLY",
    "ROW ONLY",
    "LEAD(",
    "LAG(",
    "FIRST_VALUE(",
    "LAST_VALUE(",
    "ROWS UNBOUNDED",
    "ROWS BETWEEN",
    "SESSION_CONTEXT(",
    "OPENJSON",
    "JSON_VALUE(",
    "DROP TABLE IF EXISTS",
    "CREATE OR ALTER",
    "SEQUENCE",
];

/// Drops `--` line comments and `/* */` blocks, then uppercases.
fn strip(sql: &str) -> String {
    let mut out = String::new();
    let mut in_block = false;
    for line in sql.lines() {
        let mut rest = line;
        let mut kept = String::new();
        loop {
            if in_block {
                match rest.find("*/") {
                    Some(i) => {
                        rest = &rest[i + 2..];
                        in_block = false;
                    }
                    None => break,
                }
            } else {
                let line_c = rest.find("--");
                let block_c = rest.find("/*");
                match (line_c, block_c) {
                    (Some(l), Some(b)) if b < l => {
                        kept.push_str(&rest[..b]);
                        rest = &rest[b + 2..];
                        in_block = true;
                    }
                    (Some(l), _) => {
                        kept.push_str(&rest[..l]);
                        break;
                    }
                    (None, Some(b)) => {
                        kept.push_str(&rest[..b]);
                        rest = &rest[b + 2..];
                        in_block = true;
                    }
                    (None, None) => {
                        kept.push_str(rest);
                        break;
                    }
                }
            }
        }
        out.push_str(&kept);
        out.push('\n');
    }
    out.to_uppercase()
}

fn violations(name: &str, sql: &str) -> Vec<String> {
    let s = strip(sql);
    BANNED
        .iter()
        .filter(|n| s.contains(*n))
        .map(|n| format!("{name}: {n}"))
        .collect()
}

#[test]
fn the_enroll_scripts_use_no_sql_2012_only_construct() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/sql");
    let mut bad = Vec::new();
    let mut n = 0;
    for e in fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "sql") {
            n += 1;
            let text = fs::read_to_string(&p).unwrap();
            bad.extend(violations(&p.file_name().unwrap().to_string_lossy(), &text));
        }
    }
    assert!(n >= 30, "scripts found: {n}");
    assert!(bad.is_empty(), "SQL 2012+ only constructs: {bad:?}");
}

#[test]
fn the_bootstrap_probes_use_no_sql_2012_only_construct() {
    use dl_agent_pda_sync::bootstrap::{narrow_check, probes};
    let mut bad = violations("narrow_check", &narrow_check::narrow_full_rw_query());
    bad.extend(violations("FULL_RW_SQL", probes::FULL_RW_SQL));
    assert!(bad.is_empty(), "SQL 2012+ only constructs: {bad:?}");
}

#[test]
fn the_guard_itself_flags_each_banned_construct() {
    for n in BANNED {
        assert!(
            !violations("x", &format!("SELECT 1; {n} 1")).is_empty(),
            "{n}"
        );
    }
    assert!(violations("x", "-- THROW 5\nSELECT 1 /* IIF( */").is_empty());
    assert!(
        violations(
            "x",
            "EXECUTE sys.sp_addrolemember N'a', N'b'; SELECT ISNULL(IS_MEMBER(N'r'), 0)"
        )
        .is_empty()
    );
}
