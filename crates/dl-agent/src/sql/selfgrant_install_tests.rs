use std::sync::{Arc, Mutex};

use super::*;
use crate::sql::selfgrant::{Candidate, Session, State};
use crate::store::testdir::TestDir;

struct Fake {
    /// Databases present, with the state of the service user in each.
    dbs: Vec<(&'static str, State)>,
    log: Arc<Mutex<Vec<String>>>,
}

struct Sess {
    dbs: Vec<(&'static str, State)>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Session for Sess {
    fn is_sysadmin(&mut self) -> Result<bool, crate::Error> {
        Ok(true)
    }
    fn state(&mut self, db: &str, _: &str) -> Result<State, crate::Error> {
        Ok(self
            .dbs
            .iter()
            .find(|(n, _)| *n == db)
            .map(|(_, s)| s.clone())
            .unwrap_or_default())
    }
    fn run(&mut self, sql: &str) -> Result<(), crate::Error> {
        self.log.lock().unwrap().push(sql.to_string());
        Ok(())
    }
}

impl Opener for Fake {
    fn open(&self, _: &Candidate) -> Result<Box<dyn Session>, crate::Error> {
        Ok(Box::new(Sess {
            dbs: self.dbs.clone(),
            log: self.log.clone(),
        }))
    }
}

fn env(n: &str) -> Option<String> {
    (n == "DL_AGENT_PDA_SQL_DEFAULT_PASSWORD").then(|| "pw".to_string())
}

fn bare() -> State {
    State {
        db_exists: true,
        ..State::default()
    }
}

fn full() -> State {
    State {
        db_exists: true,
        user_exists: true,
        roles: vec!["db_datareader".into(), "db_datawriter".into()],
        execute: true,
    }
}

fn run(f: &Fake, service: &str) -> Vec<Outcome> {
    let d = TestDir::new("install-grant");
    grant_all(&d.0, ".", service, f, &env, "")
}

#[test]
fn present_databases_are_granted_and_absent_ones_skipped() {
    let f = Fake {
        dbs: vec![("SMILE_FO", bare()), ("SMILE_BO", bare())],
        log: Arc::default(),
    };
    let out = run(&f, "NT AUTHORITY\\SYSTEM");
    let st = |db: &str| out.iter().find(|o| o.db == db).unwrap().status;
    assert_eq!(st("SMILE_FO"), Status::Repaired);
    assert_eq!(st("SMILE_BO"), Status::Repaired);
    assert_eq!(st("SMILE_POS"), Status::Absent);
    let log = f.log.lock().unwrap().join("\n");
    assert!(log.contains("CREATE USER"), "{log}");
    assert!(!log.contains("SMILE_POS"), "{log}");
}

#[test]
fn a_second_run_changes_nothing() {
    let f = Fake {
        dbs: SMILE_DATABASES.iter().map(|d| (*d, full())).collect(),
        log: Arc::default(),
    };
    let out = run(&f, "NT AUTHORITY\\SYSTEM");
    assert!(out.iter().all(|o| o.status == Status::NoChange));
    assert!(f.log.lock().unwrap().is_empty());
}

#[test]
fn protected_logins_are_never_touched() {
    for user in ["smile", "SMILEPMS"] {
        let f = Fake {
            dbs: vec![("SMILE_FO", bare())],
            log: Arc::default(),
        };
        let out = run(&f, user);
        assert!(out.iter().all(|o| o.status == Status::Failed), "{user}");
        assert!(f.log.lock().unwrap().is_empty(), "{user}");
    }
}

#[test]
fn smile_databases_count_as_declared() {
    assert!(crate::sql::selfgrant::is_smile_db("smile_bo"));
    assert!(!crate::sql::selfgrant::is_smile_db("OTHER"));
}

#[test]
fn describe_never_holds_a_secret() {
    let o = Outcome {
        db: "SMILE_FO".into(),
        user: "svc".into(),
        status: Status::Absent,
        created_user: false,
        roles: vec![],
        execute: false,
        admin: Some("build-default:smile".into()),
        error: None,
    };
    let s = describe(&o);
    assert!(s.contains("skipped") && !s.contains("pw"));
}
