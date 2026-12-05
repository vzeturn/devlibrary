//! srCI_SetFolioVipLevel on an older SMILE_FO schema (RT-2055): AdditionalName has no
//! LastChangeClerkID / LastChangeTime there, and a static reference to them makes the whole
//! batch fail with SQL error 207 (agent 01a205ca, batch #212). The audit columns may only
//! appear inside a dynamic statement that is built after a COL_LENGTH check.

const BUNDLE: &str = include_str!("../assets/pms-procedures.sql");

fn proc_text() -> &'static str {
    let start = BUNDLE
        .find("CREATE PROCEDURE dbo.srCI_SetFolioVipLevel")
        .expect("procedure in bundle");
    let rest = &BUNDLE[start..];
    let end = rest.find("-- @@mmarrival:batch").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn audit_columns_only_in_guarded_dynamic_sql() {
    let p = proc_text();
    assert!(p.contains("COL_LENGTH('dbo.AdditionalName', 'LastChangeClerkID')"));
    assert!(p.contains("COL_LENGTH('dbo.AdditionalName', 'LastChangeTime')"));
    assert!(p.contains("sp_executesql"));
    // The only mentions of the columns are inside N'...' literals or the COL_LENGTH checks.
    for (i, line) in p.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("--") || !(t.contains("LastChangeClerkID") || t.contains("LastChangeTime"))
        {
            continue;
        }
        assert!(
            t.contains("COL_LENGTH") || t.contains("SET @audit = N'"),
            "line {i} references an audit column statically: {t}"
        );
    }
}

#[test]
fn vip_update_stays_on_every_schema() {
    let p = proc_text();
    assert!(p.contains("UPDATE dbo.AdditionalName"));
    assert!(p.contains("VIPLevel = CASE WHEN @vipLevel = 0 THEN NULL ELSE @vipLevel END"));
    assert!(p.contains("WHERE FolioNum = @folioNum"));
}
