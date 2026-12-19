//! RT-3993: which SMILE databases the PMS server really has, and the agent's own SQL grants on
//! them. The arrival link needs SMILE_FO only; SMILE_POS and SMILE_BO exist at some sites and
//! not at others, so a missing one is a log line, never a problem and never a degraded module.
//!
//! When the service login is a sysadmin it grants itself (least privilege, the same statements
//! as the core's self-grant) in the databases that exist. The logins `smile` and `smilepms` are
//! never touched and no login or password statement is ever built.

use dl_agent::sql::selfgrant::{self, Plan};
use dl_agent::sql::setup::SMILE_DATABASES;

/// Who the agent is on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// `SUSER_SNAME()`.
    pub login: String,
    /// Member of `sysadmin`.
    pub sysadmin: bool,
}

/// The server calls detection makes (a fake in tests).
pub trait Server {
    /// The databases of `wanted` that exist and are online.
    ///
    /// # Errors
    /// The failure text (never a secret).
    fn existing(&self, wanted: &[&str]) -> Result<Vec<String>, String>;
    /// The agent's own login.
    ///
    /// # Errors
    /// The failure text.
    fn identity(&self) -> Result<Identity, String>;
    /// Runs one grant statement.
    ///
    /// # Errors
    /// The failure text.
    fn run(&self, sql: &str) -> Result<(), String>;
}

/// What detection found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// SMILE databases that exist.
    pub present: Vec<String>,
    /// Known SMILE databases that do not exist (informational).
    pub absent: Vec<String>,
    /// Databases the agent granted its own login in.
    pub granted: Vec<String>,
    /// Why something was skipped or failed (warnings, never a degraded state).
    pub notes: Vec<String>,
}

impl Report {
    /// The log line.
    pub fn line(&self) -> String {
        let list = |v: &[String]| {
            if v.is_empty() {
                "none".to_string()
            } else {
                v.join(", ")
            }
        };
        format!(
            "SMILE databases detected: {}; not on this server: {}; granted: {}",
            list(&self.present),
            list(&self.absent),
            list(&self.granted)
        )
    }
}

/// The grant statements of `login` for the databases in `present`: only its own user, only
/// existing databases.
///
/// # Errors
/// `login` is `smile` or `smilepms` (or empty), or a statement would change a login.
pub fn grant_statements(login: &str, present: &[String]) -> Result<Vec<String>, String> {
    let l = login.trim();
    if l.is_empty() {
        return Err("no login name".into());
    }
    if selfgrant::PROTECTED_USERS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(l))
    {
        return Err(format!("{l} is a protected login: left untouched"));
    }
    let plan = Plan::Repair {
        create_user: true,
        roles: selfgrant::BASE_ROLES
            .iter()
            .map(|r| (*r).to_string())
            .collect(),
        execute: true,
    };
    let mut out = Vec::new();
    for db in present {
        for s in selfgrant::statements(db, l, &plan) {
            if selfgrant::forbidden(&s) {
                return Err("a grant statement would change a login".into());
            }
            out.push(s);
        }
    }
    Ok(out)
}

/// Detects the databases, logs the list and, as sysadmin, grants the agent's own login in the
/// existing ones. Never fails: every problem is a note.
pub fn detect_and_grant(server: &dyn Server) -> Report {
    let mut report = Report::default();
    match server.existing(&SMILE_DATABASES) {
        Ok(found) => {
            for db in SMILE_DATABASES {
                if found.iter().any(|f| f.eq_ignore_ascii_case(db)) {
                    report.present.push(db.to_string());
                } else {
                    report.absent.push(db.to_string());
                }
            }
        }
        Err(e) => {
            report.notes.push(format!("database list not read: {e}"));
            dl_log::warn!("SMILE database detection failed"; error = %e);
            return report;
        }
    }
    match server.identity() {
        Ok(id) if id.sysadmin => match grant_statements(&id.login, &report.present) {
            Ok(statements) => grant(server, &statements, &mut report),
            Err(e) => report.notes.push(format!("no self-grant: {e}")),
        },
        Ok(_) => {}
        Err(e) => report.notes.push(format!("login not read: {e}")),
    }
    dl_log::info!("SMILE databases detected"; line = %report.line());
    for n in &report.notes {
        dl_log::warn!("SMILE database setup note"; note = %n);
    }
    report
}

/// The live server: one session on `master` of the PMS connection.
pub struct TdsServer<'a> {
    target: super::tds::Target<'a>,
}

impl<'a> TdsServer<'a> {
    /// A server reached through the settings' PMS connection.
    pub fn new(target: super::tds::Target<'a>) -> TdsServer<'a> {
        TdsServer { target }
    }

    fn client(&self) -> Result<dl_tds::Client, String> {
        super::tds::connect(self.target, Some("master"))
            .map_err(|e| super::tds::exec_error(&e).to_string())
    }
}

fn first_text(results: &dl_tds::Results, i: usize) -> Option<String> {
    results
        .rows()
        .first()
        .and_then(|r| match r.values().get(i) {
            Some(dl_tds::Value::String(s)) => Some(s.clone()),
            _ => None,
        })
}

impl Server for TdsServer<'_> {
    fn existing(&self, wanted: &[&str]) -> Result<Vec<String>, String> {
        let mut c = self.client()?;
        let r = c
            .query("SELECT name FROM sys.databases WHERE state = 0", &[])
            .map_err(|e| super::tds::exec_error(&e).to_string())?;
        Ok(r.rows()
            .iter()
            .filter_map(|row| match row.values().first() {
                Some(dl_tds::Value::String(s)) => Some(s.clone()),
                _ => None,
            })
            .filter(|n| wanted.iter().any(|w| w.eq_ignore_ascii_case(n)))
            .collect())
    }

    fn identity(&self) -> Result<Identity, String> {
        let mut c = self.client()?;
        let r = c
            .query(
                "SELECT CAST(SUSER_SNAME() AS NVARCHAR(256)), CAST(IS_SRVROLEMEMBER(N'sysadmin') AS NVARCHAR(4))",
                &[],
            )
            .map_err(|e| super::tds::exec_error(&e).to_string())?;
        Ok(Identity {
            login: first_text(&r, 0).unwrap_or_default(),
            sysadmin: first_text(&r, 1).as_deref() == Some("1"),
        })
    }

    fn run(&self, sql: &str) -> Result<(), String> {
        if selfgrant::forbidden(sql) {
            return Err("refused: the statement would change a login".into());
        }
        let mut c = self.client()?;
        c.execute(sql, &[])
            .map(|_| ())
            .map_err(|e| super::tds::exec_error(&e).to_string())
    }
}

fn grant(server: &dyn Server, statements: &[String], report: &mut Report) {
    for db in report.present.clone() {
        let prefix = format!("EXEC [{db}].");
        let mine: Vec<&String> = statements
            .iter()
            .filter(|s| s.starts_with(&prefix))
            .collect();
        let mut ok = true;
        for s in mine {
            if let Err(e) = server.run(s) {
                report.notes.push(format!("{db}: grant failed: {e}"));
                ok = false;
                break;
            }
        }
        if ok {
            report.granted.push(db);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        dbs: Vec<&'static str>,
        who: Result<Identity, String>,
        ran: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(dbs: &[&'static str], login: &str, sysadmin: bool) -> Fake {
            Fake {
                dbs: dbs.to_vec(),
                who: Ok(Identity {
                    login: login.into(),
                    sysadmin,
                }),
                ran: RefCell::default(),
            }
        }
    }

    impl Server for Fake {
        fn existing(&self, wanted: &[&str]) -> Result<Vec<String>, String> {
            Ok(wanted
                .iter()
                .filter(|w| self.dbs.contains(w))
                .map(|w| (*w).to_string())
                .collect())
        }
        fn identity(&self) -> Result<Identity, String> {
            self.who.clone()
        }
        fn run(&self, sql: &str) -> Result<(), String> {
            self.ran.borrow_mut().push(sql.to_string());
            Ok(())
        }
    }

    #[test]
    fn no_smile_bo_is_a_normal_detection_not_an_error() {
        let f = Fake::new(&["SMILE_FO", "SMILE_POS"], "NT AUTHORITY\\SYSTEM", false);
        let r = detect_and_grant(&f);
        assert_eq!(r.present, ["SMILE_FO", "SMILE_POS"]);
        assert_eq!(r.absent, ["SMILE_BO"]);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        assert_eq!(
            r.line(),
            "SMILE databases detected: SMILE_FO, SMILE_POS; not on this server: SMILE_BO; granted: none"
        );
        assert!(f.ran.borrow().is_empty(), "not sysadmin: nothing is run");
    }

    #[test]
    fn sysadmin_grants_its_own_login_in_existing_databases_only() {
        let f = Fake::new(&["SMILE_FO"], "NT AUTHORITY\\SYSTEM", true);
        let r = detect_and_grant(&f);
        assert_eq!(r.granted, ["SMILE_FO"]);
        let ran = f.ran.borrow();
        assert!(!ran.is_empty());
        for s in ran.iter() {
            assert!(s.starts_with("EXEC [SMILE_FO]."), "{s}");
            assert!(s.contains("NT AUTHORITY"), "{s}");
            assert!(!s.contains("SMILE_BO") && !s.contains("SMILE_POS"), "{s}");
            assert!(!selfgrant::forbidden(s), "{s}");
            let l = s.to_ascii_lowercase();
            assert!(!l.contains("alter login") && !l.contains("password"), "{s}");
            assert!(!l.contains("smilepms") && !l.contains("[smile]"), "{s}");
        }
    }

    #[test]
    fn protected_logins_are_never_granted_or_altered() {
        for login in ["smile", "SMILEPMS", " smile "] {
            assert!(
                grant_statements(login, &["SMILE_FO".into()]).is_err(),
                "{login}"
            );
            let f = Fake::new(&["SMILE_FO"], login, true);
            let r = detect_and_grant(&f);
            assert!(f.ran.borrow().is_empty());
            assert!(r.granted.is_empty());
            assert!(r.notes[0].contains("protected"), "{:?}", r.notes);
        }
    }

    #[test]
    fn grant_statements_cover_existing_databases_only() {
        let s = grant_statements("svc", &["SMILE_FO".into(), "SMILE_POS".into()]).expect("ok");
        assert!(s.iter().all(|x| !x.contains("SMILE_BO")));
        assert!(s.iter().any(|x| x.starts_with("EXEC [SMILE_POS].")));
    }

    #[test]
    fn an_unreadable_list_is_a_note_not_a_failure() {
        struct Down;
        impl Server for Down {
            fn existing(&self, _: &[&str]) -> Result<Vec<String>, String> {
                Err("connect failed".into())
            }
            fn identity(&self) -> Result<Identity, String> {
                Err("down".into())
            }
            fn run(&self, _: &str) -> Result<(), String> {
                Err("down".into())
            }
        }
        let r = detect_and_grant(&Down);
        assert!(r.present.is_empty());
        assert_eq!(r.notes.len(), 1);
    }
}
