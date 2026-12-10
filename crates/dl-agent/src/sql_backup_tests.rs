//! Tests of `sql.backup` (RT-2172) with a scripted SQL session.

use super::*;

const CONTRACT: &str = include_str!("../../../docs/contracts/rt-verbs.json");

/// The fixture entry of one verb: what the hub delivers and a sample answer.
fn contract(kind: &str) -> (Value, Value) {
    let fx = dl_json::parse(CONTRACT).unwrap();
    let k = &fx["kinds"][kind];
    assert_eq!(k["hub_to_agent"]["kind"].as_str(), Some(kind));
    (k["hub_to_agent"]["args"].clone(), k["agent_result"].clone())
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, _)| k.to_string())
        .collect();
    k.sort();
    k
}

struct Db {
    log: Vec<String>,
    state: Option<&'static str>,
    size: u64,
    default_dir: Option<&'static str>,
    free_mb: Option<u64>,
    fail_backup: bool,
    fail_verify: bool,
    size_error: bool,
}

impl Db {
    fn new() -> Db {
        Db {
            log: Vec::new(),
            state: Some("ONLINE"),
            size: 2_000_000_000,
            default_dir: Some("D:\\SQL\\Backup"),
            free_mb: Some(50_000),
            size_error: false,
            fail_backup: false,
            fail_verify: false,
        }
    }
}

impl SqlRun for Db {
    fn query(&mut self, q: &str, p: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        self.log.push(format!("{q} {p:?}"));
        if q == sql::SIZE && self.size_error {
            return Err("permission denied on sys.master_files".into());
        }
        Ok(match q {
            sql::DATABASE => self
                .state
                .map(|s| vec![json!({"name": "SMILE_POS", "state_desc": s})])
                .unwrap_or_default(),
            sql::SIZE => vec![json!({"bytes": self.size})],
            sql::DEFAULT_DIR => {
                vec![json!({"dir": self.default_dir.map_or(Value::Null, Value::from)})]
            }
            sql::FREE_SPACE => self
                .free_mb
                .map(|mb| {
                    vec![
                        json!({"drive": "C", "MB free": 1}),
                        json!({"drive": "D", "MB free": mb}),
                    ]
                })
                .unwrap_or_default(),
            sql::RECORD => vec![json!({"bytes": 1_900_000_000u64, "has_checksum": 1})],
            _ => Vec::new(),
        })
    }
    fn run(&mut self, q: &str, p: &[(&str, &str)]) -> Result<(), String> {
        self.log.push(format!("{q} {p:?}"));
        if (q == sql::BACKUP && self.fail_backup) || (q == sql::VERIFY && self.fail_verify) {
            return Err("Msg 3201 Cannot open backup device 'D:\\secret path'".into());
        }
        Ok(())
    }
}

struct Host;
impl BackupHost for Host {
    fn unix_seconds(&self) -> u64 {
        1_765_000_000 // 2025-12-06 05:46:40 UTC
    }
    fn file_size(&self, _: &str) -> Option<u64> {
        Some(1_950_000_000)
    }
    fn sha256(&self, _: &str) -> Option<String> {
        Some("ab".repeat(32))
    }
}

fn call(db: &mut Db, args: Value) -> (bool, Value) {
    let (ok, out) = handle(&args, db, &Host);
    (ok, dl_json::parse(&out).unwrap())
}

#[test]
fn contract_fixture_args_are_taken_and_the_answer_has_the_fixture_keys() {
    let (args, sample) = contract(KIND);
    let mut db = Db::new();
    let (ok, v) = call(&mut db, args);
    assert!(ok, "{v}");
    assert_eq!(keys(&v), keys(&sample));
    assert_eq!(
        v["path"]
            .as_str()
            .map(|p| p.starts_with("D:\\Backups\\SMILE_POS_")),
        Some(true)
    );
}

#[test]
fn stamp_is_the_utc_time() {
    assert_eq!(stamp(0), "19700101_000000");
    assert_eq!(stamp(1_765_000_000), "20251206_054640");
    assert_eq!(stamp(1_709_164_800 - 1), "20240228_235959");
    assert_eq!(stamp(1_709_164_800), "20240229_000000");
}

#[test]
fn backs_up_copy_only_with_checksum_then_verifies_and_reports() {
    let mut db = Db::new();
    let (ok, v) = call(&mut db, json!({"database": "SMILE_POS"}));
    assert!(ok, "{v}");
    assert_eq!(v["state"].as_str(), Some("verified"));
    assert_eq!(
        v["path"].as_str(),
        Some("D:\\SQL\\Backup\\SMILE_POS_20251206_054640_copyonly.bak")
    );
    assert_eq!(v["size_bytes"].as_u64(), Some(1_950_000_000));
    assert_eq!(v["sha256"].as_str().map(str::len), Some(64));
    assert_eq!(v["copy_only"].as_bool(), Some(true));
    assert_eq!(v["verified"].as_bool(), Some(true));
    assert_eq!(v["page_checksums"].as_bool(), Some(true));
    assert!(v["duration_ms"].as_u64().is_some());
    let backup = db
        .log
        .iter()
        .position(|l| l.starts_with(sql::BACKUP))
        .unwrap();
    let verify = db
        .log
        .iter()
        .position(|l| l.starts_with(sql::VERIFY))
        .unwrap();
    assert!(backup < verify, "verify runs after the backup");
    assert!(sql::BACKUP.contains("COPY_ONLY") && sql::BACKUP.contains("CHECKSUM"));
    assert!(sql::VERIFY.starts_with("RESTORE VERIFYONLY") && sql::VERIFY.contains("CHECKSUM"));
}

#[test]
fn the_database_name_travels_as_a_parameter_never_in_the_statement() {
    let mut db = Db::new();
    assert!(call(&mut db, json!({"database": "SMILE_POS"})).0);
    for l in db.log.iter().filter(|l| l.starts_with("BACKUP")) {
        assert!(l.starts_with(sql::BACKUP));
    }
    assert!(!sql::BACKUP.contains("SMILE"));
    assert!(
        db.log
            .iter()
            .any(|l| l.contains("(\"@db\", \"SMILE_POS\")"))
    );
}

#[test]
fn it_never_deletes_anything() {
    for text in [
        sql::BACKUP,
        sql::VERIFY,
        sql::RECORD,
        sql::DATABASE,
        sql::SIZE,
        sql::FREE_SPACE,
    ] {
        let up = text.to_uppercase();
        for bad in [
            "DELETE",
            "XP_DELETE",
            "XP_CMDSHELL",
            "DROP",
            "FORMAT",
            "INIT,",
        ] {
            assert!(!up.contains(bad), "{text} contains {bad}");
        }
    }
    let mut db = Db::new();
    db.fail_verify = true;
    let (ok, v) = call(&mut db, json!({"database": "SMILE_POS"}));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("VERIFY_FAILED"));
    assert!(
        v["path"].as_str().is_some(),
        "the file is named, not removed"
    );
    assert!(!db.log.iter().any(|l| l.to_uppercase().contains("DELETE")));
}

#[test]
fn an_explicit_folder_is_used_and_not_the_default() {
    let mut db = Db::new();
    db.default_dir = None;
    let (ok, v) = call(
        &mut db,
        json!({"database": "SMILE_POS", "dir": "D:\\Safe\\"}),
    );
    assert!(ok, "{v}");
    assert!(
        v["path"]
            .as_str()
            .unwrap()
            .starts_with("D:\\Safe\\SMILE_POS_")
    );
    assert!(!db.log.iter().any(|l| l.starts_with(sql::DEFAULT_DIR)));
}

#[test]
fn not_enough_free_space_refuses_before_any_backup() {
    let mut db = Db::new();
    db.free_mb = Some(1000);
    let (ok, v) = call(&mut db, json!({"database": "SMILE_POS"}));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("NO_SPACE"));
    assert!(v["free_bytes"].as_u64().unwrap() < v["needed_bytes"].as_u64().unwrap());
    assert!(!db.log.iter().any(|l| l.starts_with(sql::BACKUP)));
}

#[test]
fn a_size_that_cannot_be_read_refuses_instead_of_counting_zero() {
    let mut db = Db::new();
    db.size_error = true;
    let (ok, v) = call(&mut db, json!({"database": "SMILE_POS"}));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("SPACE_UNKNOWN"));
    assert!(!db.log.iter().any(|l| l.starts_with(sql::BACKUP)));
    let mut db = Db::new();
    db.size = 0;
    assert_eq!(
        call(&mut db, json!({"database": "SMILE_POS"})).1["code"].as_str(),
        Some("SPACE_UNKNOWN")
    );
}

#[test]
fn free_space_that_cannot_be_read_refuses_too() {
    let mut db = Db::new();
    db.free_mb = None;
    let (ok, v) = call(&mut db, json!({"database": "SMILE_POS"}));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("SPACE_UNKNOWN"));
}

#[test]
fn missing_offline_and_no_folder_are_refused() {
    let mut db = Db::new();
    db.state = None;
    assert_eq!(
        call(&mut db, json!({"database": "X"})).1["code"].as_str(),
        Some("DB_NOT_FOUND")
    );
    let mut db = Db::new();
    db.state = Some("RESTORING");
    assert_eq!(
        call(&mut db, json!({"database": "X"})).1["code"].as_str(),
        Some("DB_NOT_ONLINE")
    );
    let mut db = Db::new();
    db.default_dir = None;
    assert_eq!(
        call(&mut db, json!({"database": "X"})).1["code"].as_str(),
        Some("NO_BACKUP_DIR")
    );
}

#[test]
fn sql_error_text_never_reaches_the_answer() {
    let mut db = Db::new();
    db.fail_backup = true;
    let (ok, out) = handle(&json!({"database": "SMILE_POS"}), &mut db, &Host);
    assert!(!ok);
    assert!(out.contains("BACKUP_FAILED"));
    assert!(
        !out.contains("secret path") && !out.contains("3201"),
        "{out}"
    );
}

#[test]
fn bad_arguments_are_refused_without_touching_sql() {
    for bad in [
        json!({}),
        json!({"database": "a;b"}),
        json!({"database": "x y"}),
        json!({"database": "SMILE_POS", "dir": "\\\\server\\share"}),
        json!({"database": "SMILE_POS", "dir": "D:\\a\\..\\b"}),
        json!({"database": "SMILE_POS", "dir": "relative"}),
        json!({"database": "SMILE_POS", "dir": 5}),
    ] {
        let mut db = Db::new();
        let (ok, out) = handle(&bad, &mut db, &Host);
        assert!(!ok, "{bad}");
        assert!(out.contains("BAD_ARGUMENTS"), "{out}");
        assert!(db.log.is_empty());
    }
}
