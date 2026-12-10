//! Tests of `sql.restore_test` (RT-2207) with a scripted SQL session; no SQL Server.

use super::*;

const CONTRACT: &str = include_str!("../../../docs/contracts/rt-verbs.json");

struct Db {
    log: Vec<String>,
    scratch_there: bool,
    source_there: bool,
    fail_filelist: bool,
    fail_restore: bool,
    fail_count: bool,
    fail_drop: bool,
}

impl Db {
    fn new() -> Db {
        Db {
            log: Vec::new(),
            scratch_there: false,
            source_there: true,
            fail_filelist: false,
            fail_restore: false,
            fail_count: false,
            fail_drop: false,
        }
    }
    fn ran(&self, needle: &str) -> usize {
        self.log.iter().filter(|l| l.contains(needle)).count()
    }
}

impl SqlRun for Db {
    fn query(&mut self, q: &str, p: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        self.log.push(format!("{q} {p:?}"));
        Ok(match q {
            sql::DATABASE => {
                let name = p[0].1;
                let there = if name.starts_with(PREFIX) {
                    self.scratch_there
                } else {
                    self.source_there
                };
                if there {
                    vec![json!({"name": name, "state_desc": "ONLINE"})]
                } else {
                    Vec::new()
                }
            }
            sql::FILELIST if self.fail_filelist => return Err("Msg 3201 secret".into()),
            sql::FILELIST => vec![
                json!({"LogicalName": "SMILE_POS", "Type": "D"}),
                json!({"LogicalName": "SMILE_POS_log", "Type": "L"}),
            ],
            sql::DATA_DIR => vec![json!({"dir": "D:\\SQL\\Data\\"})],
            q if q.contains("sys.tables") => vec![
                json!({"schema_name": "dbo", "name": "orders"}),
                json!({"schema_name": "dbo", "name": "order_lines"}),
            ],
            q if q.contains("COUNT_BIG") => {
                if self.fail_count {
                    return Err("boom".into());
                }
                let n = if q.contains("[rt_restore_")
                    || q.contains("[SMILE_POS].") && q.contains("orders]") && !q.contains("lines")
                {
                    120
                } else {
                    480
                };
                vec![json!({"n": n})]
            }
            _ => Vec::new(),
        })
    }
    fn run(&mut self, q: &str, p: &[(&str, &str)]) -> Result<(), String> {
        self.log.push(format!("{q} {p:?}"));
        if (q.starts_with("RESTORE DATABASE") && self.fail_restore)
            || (q.starts_with("IF DB_ID") && self.fail_drop)
        {
            return Err("Msg 3201 Cannot open backup device 'D:\\secret'".into());
        }
        Ok(())
    }
}

struct Host;
impl BackupHost for Host {
    fn unix_seconds(&self) -> u64 {
        1_765_000_000
    }
    fn file_size(&self, _: &str) -> Option<u64> {
        None
    }
    fn sha256(&self, _: &str) -> Option<String> {
        None
    }
}

fn args() -> Value {
    json!({"backup_path": "D:\\Backups\\SMILE_POS.bak", "database": "SMILE_POS", "scratch_db": "rt_restore_SMILE_POS"})
}

fn call(db: &mut Db, a: Value) -> (bool, Value) {
    let (ok, out) = handle(&a, db, &Host);
    (ok, dl_json::parse(&out).unwrap())
}

#[test]
fn contract_fixture_args_are_taken_and_the_answer_has_the_fixture_keys() {
    let fx = dl_json::parse(CONTRACT).unwrap();
    let k = &fx["kinds"][KIND];
    let mut db = Db::new();
    let (ok, v) = call(&mut db, k["hub_to_agent"]["args"].clone());
    assert!(ok, "{v}");
    for (key, _) in k["agent_result"].as_object().unwrap().iter() {
        assert!(v.get(key).is_some(), "missing {key}");
    }
    assert_eq!(v["exit_code"].as_u64(), Some(0));
    assert_eq!(v["scratch_dropped"].as_bool(), Some(true));
    assert_eq!(v["tables"][0]["name"].as_str(), Some("orders"));
}

#[test]
fn restores_to_the_default_data_dir_counts_and_drops() {
    let mut db = Db::new();
    let (ok, v) = call(&mut db, args());
    assert!(ok, "{v}");
    assert_eq!(v["state"].as_str(), Some("restored"));
    assert_eq!(v["tables"].as_array().unwrap().len(), 2);
    assert_eq!(v["tables"][0]["match"].as_bool(), Some(true));
    let restore = db
        .log
        .iter()
        .find(|l| l.starts_with("RESTORE DATABASE"))
        .unwrap();
    assert!(restore.contains("[rt_restore_SMILE_POS]"));
    assert!(
        restore.contains("MOVE N'SMILE_POS' TO N'D:\\SQL\\Data\\rt_restore_SMILE_POS_0.mdf'"),
        "{restore}"
    );
    assert!(restore.contains("rt_restore_SMILE_POS_1.ldf"));
    assert!(!restore.contains("REPLACE"));
    assert_eq!(db.ran("DROP DATABASE [rt_restore_SMILE_POS]"), 1);
}

#[test]
fn counts_only_when_the_source_is_unreachable() {
    let mut db = Db::new();
    db.source_there = false;
    let (ok, v) = call(&mut db, args());
    assert!(ok, "{v}");
    assert!(v["tables"][0].get("source_rows").is_none());
    assert_eq!(db.ran("[SMILE_POS]."), 0);
}

#[test]
fn tables_arg_limits_the_comparison() {
    let mut a = args();
    if let Value::Object(m) = &mut a {
        m.insert("tables", "orders, sales.lines");
    }
    let mut db = Db::new();
    let (ok, v) = call(&mut db, a);
    assert!(ok, "{v}");
    assert_eq!(v["tables"][1]["name"].as_str(), Some("sales.lines"));
    assert_eq!(db.ran("sys.tables"), 0);
}

#[test]
fn a_missing_scratch_name_is_generated_with_the_prefix() {
    let mut a = args();
    if let Value::Object(m) = &mut a {
        m.remove("scratch_db");
    }
    let mut db = Db::new();
    let (ok, v) = call(&mut db, a);
    assert!(ok, "{v}");
    assert_eq!(v["scratch_db"].as_str(), Some("rt_restore_20251206_054640"));
}

#[test]
fn production_and_out_of_prefix_names_are_refused_before_any_sql() {
    for (field, val) in [
        ("database", "smile"),
        ("database", "SmilePMS"),
        ("scratch_db", "smile"),
        ("scratch_db", "SMILEPMS"),
        ("scratch_db", "SMILE_POS"),
        ("scratch_db", "tempdb"),
        ("scratch_db", "rt_restore_"),
        ("scratch_db", "xrt_restore_a"),
        ("scratch_db", "rt_restore_a]; DROP"),
    ] {
        let mut a = args();
        if let Value::Object(m) = &mut a {
            m.insert(field, val);
        }
        let mut db = Db::new();
        let (ok, v) = call(&mut db, a);
        assert!(!ok, "{field}={val}");
        assert!(db.log.is_empty(), "{field}={val}");
        assert_ne!(v["exit_code"].as_u64(), Some(0));
        assert!(!v.to_string().contains("DROP"));
    }
}

#[test]
fn bad_paths_are_refused() {
    for p in ["SMILE.bak", "D:\\a\\..\\b.bak", "D:\\a\\b.mdf"] {
        let mut a = args();
        if let Value::Object(m) = &mut a {
            m.insert("backup_path", p);
        }
        let mut db = Db::new();
        let (ok, v) = call(&mut db, a);
        assert!(!ok);
        assert_eq!(v["code"].as_str(), Some("BAD_ARGUMENTS"));
        assert!(db.log.is_empty());
    }
}

#[test]
fn an_existing_scratch_is_neither_touched_nor_dropped() {
    let mut db = Db::new();
    db.scratch_there = true;
    let (ok, v) = call(&mut db, args());
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("SCRATCH_EXISTS"));
    assert_eq!(db.ran("DROP DATABASE"), 0);
    assert_eq!(db.ran("RESTORE"), 0);
}

#[test]
fn the_scratch_is_dropped_on_every_error_path() {
    for which in 0..3 {
        let mut db = Db::new();
        match which {
            0 => db.fail_restore = true,
            1 => db.fail_count = true,
            _ => db.fail_filelist = true,
        }
        let (ok, v) = call(&mut db, args());
        assert!(!ok, "{which}");
        assert_eq!(v["scratch_dropped"].as_bool(), Some(true), "{which}");
        assert_eq!(db.ran("DROP DATABASE [rt_restore_SMILE_POS]"), 1, "{which}");
        assert!(!v.to_string().contains("secret"));
    }
}

#[test]
fn drop_scratch_false_keeps_it_after_a_good_run_only() {
    let mut a = args();
    if let Value::Object(m) = &mut a {
        m.insert("drop_scratch", false);
    }
    let mut db = Db::new();
    let (ok, v) = call(&mut db, a.clone());
    assert!(ok);
    assert_eq!(v["scratch_dropped"].as_bool(), Some(false));
    assert_eq!(db.ran("DROP DATABASE"), 0);
    let mut db = Db::new();
    db.fail_restore = true;
    let (ok, v) = call(&mut db, a);
    assert!(!ok);
    assert_eq!(v["scratch_dropped"].as_bool(), Some(true));
}

#[test]
fn a_failed_drop_is_reported_not_hidden() {
    let mut db = Db::new();
    db.fail_drop = true;
    let (ok, v) = call(&mut db, args());
    assert!(!ok);
    assert_eq!(v["scratch_dropped"].as_bool(), Some(false));
    assert_eq!(v["exit_code"].as_u64(), Some(1));
}
