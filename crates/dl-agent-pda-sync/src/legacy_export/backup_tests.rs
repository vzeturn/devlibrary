use std::path::PathBuf;

use super::backup::{KEEP_BACKUPS, native_step, sha256_file, take_verified};
use super::sources::{ExportError, LegacySqlSource, Result};
use crate::config::codes;

fn tmp() -> PathBuf {
    let p = std::env::temp_dir()
        .join("pda-legacy-backup-unit")
        .join(dl_uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn a_verified_backup_holds_the_zip_and_the_pda_db() {
    let t = tmp();
    let zip = t.join("b.zip");
    let db = t.join("pda.db");
    std::fs::write(&zip, b"zipbytes").unwrap();
    std::fs::write(&db, b"dbbytes").unwrap();
    let sha = sha256_file(&zip).unwrap();
    let r = take_verified(&t.join("bk"), "run-1", Some(&db), &zip, &sha).unwrap();
    assert_eq!((r.files, r.bytes), (2, 15));
    assert_eq!(std::fs::read(r.dir.join("pda.db")).unwrap(), b"dbbytes");
    assert_eq!(sha256_file(&r.dir.join("bundle.zip")).unwrap(), sha);
}

#[test]
fn from_sql_backs_up_the_zip_only() {
    let t = tmp();
    let zip = t.join("b.zip");
    std::fs::write(&zip, b"z").unwrap();
    let sha = sha256_file(&zip).unwrap();
    let r = take_verified(&t.join("bk"), "run-2", None, &zip, &sha).unwrap();
    assert_eq!(r.files, 1);
}

#[test]
fn a_zip_that_no_longer_matches_its_hash_is_refused() {
    let t = tmp();
    let zip = t.join("b.zip");
    std::fs::write(&zip, b"z").unwrap();
    let e = take_verified(&t.join("bk"), "run-3", None, &zip, &"0".repeat(64)).unwrap_err();
    assert_eq!(e.code, codes::LEGACY_BACKUP_FAILED);
    assert!(e.refusal);
    assert!(
        !t.join("bk").join("run-3").exists(),
        "nothing is written for a refused backup"
    );
}

#[test]
fn a_missing_zip_and_a_bad_run_id_are_refused() {
    let t = tmp();
    assert!(take_verified(&t.join("bk"), "r", None, &t.join("none.zip"), "x").is_err());
    let zip = t.join("b.zip");
    std::fs::write(&zip, b"z").unwrap();
    let sha = sha256_file(&zip).unwrap();
    assert!(take_verified(&t.join("bk"), "../x", None, &zip, &sha).is_err());
}

#[test]
fn only_the_newest_backups_are_kept() {
    let t = tmp();
    let zip = t.join("b.zip");
    std::fs::write(&zip, b"z").unwrap();
    let sha = sha256_file(&zip).unwrap();
    for i in 0..(KEEP_BACKUPS + 2) {
        take_verified(&t.join("bk"), &format!("run-{i}"), None, &zip, &sha).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let n = std::fs::read_dir(t.join("bk")).unwrap().count();
    assert_eq!(n, KEEP_BACKUPS);
    assert!(
        t.join("bk")
            .join(format!("run-{}", KEEP_BACKUPS + 1))
            .is_dir()
    );
}

struct Sql(std::sync::Mutex<Vec<String>>, bool);

impl LegacySqlSource for Sql {
    fn database(&self) -> String {
        "SMILE_POS".into()
    }
    fn rvc_list(&self) -> Result<Vec<(i32, String)>> {
        Ok(vec![])
    }
    fn pda_tables(&self) -> Result<Vec<(String, i64)>> {
        Ok(vec![])
    }
    fn columns(&self, _q: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn for_each_row(
        &self,
        _q: &str,
        _c: &[String],
        _s: &mut dyn FnMut(Vec<dl_tds::Value>) -> Result<()>,
    ) -> Result<()> {
        Ok(())
    }
    fn native_backup(&self, file: &str) -> Result<Option<u64>> {
        self.0.lock().unwrap().push(file.to_owned());
        if self.1 {
            Ok(Some(7))
        } else {
            Err(ExportError::new(
                "zip",
                codes::LEGACY_BACKUP_FAILED,
                "BACKUP DATABASE is denied",
            ))
        }
    }
}

#[test]
fn the_native_backup_goes_to_db_bak_in_the_backup_folder() {
    let t = tmp();
    let sql = Sql(Default::default(), true);
    assert_eq!(native_step(Some(&sql), &t).unwrap(), Some(7));
    assert!(sql.0.lock().unwrap()[0].ends_with("db.bak"));
}

#[test]
fn a_refused_native_backup_refuses_the_run_and_a_non_sql_source_needs_none() {
    let t = tmp();
    let sql = Sql(Default::default(), false);
    let e = native_step(Some(&sql), &t).unwrap_err();
    assert_eq!(e.code, codes::LEGACY_BACKUP_FAILED);
    assert!(e.message.contains("BACKUP DATABASE is denied"));
    assert_eq!(native_step(None, &t).unwrap(), None);
}
