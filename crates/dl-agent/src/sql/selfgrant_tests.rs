use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dl_json::{Value, json};

use super::*;
use crate::store::testdir::TestDir;
use crate::supervisor::ModuleContext;

fn want() -> Want {
    Want::from_config(&Value::Null)
}

fn present(user_exists: bool, roles: &[&str], execute: bool) -> State {
    State {
        db_exists: true,
        user_exists,
        roles: roles.iter().map(|r| r.to_string()).collect(),
        execute,
    }
}

#[test]
fn off_never_touches_the_server() {
    let st = present(false, &[], false);
    assert_eq!(decide(Setting::Off, Some(4063), &st, &want()), Plan::Off);
    let r = Request {
        db: "SMILE_BO",
        user: "svc",
        number: Some(4063),
        setting: Setting::Off,
        want: want(),
    };
    let opener = FakeOpener::new(&[("sql.json:SMILE_FO", true, st)]);
    let cands = [cand("sql.json:SMILE_FO")];
    assert_eq!(repair(&r, &cands, &opener).status, Status::Off);
    assert_eq!(opener.opened.load(Ordering::SeqCst), 0);
}

#[test]
fn a_database_missing_on_the_server_is_skipped() {
    let st = State::default();
    assert_eq!(
        decide(Setting::Auto, Some(4060), &st, &want()),
        Plan::Absent
    );
    let opener = FakeOpener::new(&[("a", true, st)]);
    let out = run("SMILE_BO", Some(4060), &opener, &["a"]);
    assert_eq!(out.status, Status::Absent);
    assert!(opener.log.lock().unwrap().is_empty());
}

#[test]
fn a_missing_user_gets_the_user_and_every_role() {
    let plan = decide(
        Setting::Auto,
        Some(4063),
        &present(false, &[], false),
        &want(),
    );
    assert_eq!(
        plan,
        Plan::Repair {
            create_user: true,
            roles: vec!["db_datareader".into(), "db_datawriter".into()],
            execute: true
        }
    );
}

#[test]
fn nothing_is_done_when_the_login_already_has_everything() {
    let st = present(true, &["DB_DataReader", "db_datawriter"], true);
    assert_eq!(
        decide(Setting::Auto, Some(4063), &st, &want()),
        Plan::NoChange
    );
    assert_eq!(decide(Setting::Auto, None, &st, &want()), Plan::NoChange);
    let opener = FakeOpener::new(&[("a", true, st)]);
    let out = run("SMILE_BO", Some(4063), &opener, &["a"]);
    assert_eq!(out.status, Status::NoChange);
    assert!(opener.log.lock().unwrap().is_empty());
}

#[test]
fn only_the_missing_grants_are_added() {
    let st = present(true, &["db_datareader"], false);
    assert_eq!(
        decide(Setting::Auto, None, &st, &want()),
        Plan::Repair {
            create_user: false,
            roles: vec!["db_datawriter".into()],
            execute: true
        }
    );
}

#[test]
fn errors_that_are_not_access_errors_do_not_trigger() {
    let st = present(false, &[], false);
    for n in [1205, 1222, 18456, 208, 53] {
        assert_eq!(decide(Setting::Auto, Some(n), &st, &want()), Plan::NoChange);
    }
    for n in [4060, 4063, 916] {
        assert!(triggers(Some(n)));
    }
}

#[test]
fn error_numbers_come_from_the_server_message() {
    let m = "SMILE_BO: connect failed: sql_access_denied: mssql: Cannot open database \"SMILE_BO\" requested by the login. The login failed. (number 4063, state 1, class 11, line 1)";
    assert_eq!(error_number(m), Some(4063));
    assert_eq!(error_number("connection refused"), None);
}

#[test]
fn extra_roles_are_limited_to_the_allowlist() {
    let w = Want::from_config(
        &json!({"sql_self_grant_roles": ["db_ddladmin", "db_owner", "sysadmin", "db_datareader"]}),
    );
    assert_eq!(w.roles, ["db_datareader", "db_datawriter", "db_ddladmin"]);
}

#[test]
fn the_sql_text_is_pinned() {
    let plan = Plan::Repair {
        create_user: true,
        roles: vec!["db_datareader".into(), "db_datawriter".into()],
        execute: true,
    };
    assert_eq!(
        statements("SMILE_BO", "NT AUTHORITY\\SYSTEM", &plan),
        [
            "EXEC [SMILE_BO].sys.sp_executesql N'IF USER_ID(N''NT AUTHORITY\\SYSTEM'') IS NULL CREATE USER [NT AUTHORITY\\SYSTEM] FOR LOGIN [NT AUTHORITY\\SYSTEM]'",
            "EXEC [SMILE_BO].sys.sp_executesql N'EXEC sp_addrolemember N''db_datareader'', N''NT AUTHORITY\\SYSTEM'''",
            "EXEC [SMILE_BO].sys.sp_executesql N'EXEC sp_addrolemember N''db_datawriter'', N''NT AUTHORITY\\SYSTEM'''",
            "EXEC [SMILE_BO].sys.sp_executesql N'GRANT EXECUTE TO [NT AUTHORITY\\SYSTEM]'",
        ]
    );
    assert!(statements("SMILE_BO", "svc", &Plan::NoChange).is_empty());
    assert!(statements("a]b", "o'k", &plan)[0].starts_with("EXEC [a]]b].sys"));
}

#[test]
fn login_changes_and_server_roles_are_never_generated_or_run() {
    for bad in [
        concat!("ALTER ", "LOGIN smile disable"),
        concat!("alter  ", "login x disable"),
        concat!("CREATE ", "LOGIN x"),
        concat!("EXEC sp_add", "srvrolemember 'x', 'sys", "admin'"),
        "EXEC sp_addrolemember N'db_owner', N'x'",
        concat!("EXEC sp_", "password NULL, 'x', 'smile'"),
    ] {
        assert!(forbidden(bad), "{bad}");
    }
    let all = Want::from_config(&json!({"sql_self_grant_roles": ["db_ddladmin", "db_owner"]}));
    let plan = decide(Setting::Auto, Some(4063), &present(false, &[], false), &all);
    for s in statements("SMILE_BO", "svc", &plan) {
        assert!(!forbidden(&s), "{s}");
    }
}

#[test]
fn a_forbidden_statement_is_refused_before_it_reaches_the_server() {
    // A user name built to smuggle a login change into a statement is refused, not run.
    let st = present(false, &[], false);
    let opener = FakeOpener::new(&[("a", true, st)]);
    let out = repair(
        &Request {
            db: "SMILE_BO",
            user: concat!("x] WITH ", "PASSWORD = 'y"),
            number: Some(4063),
            setting: Setting::Auto,
            want: want(),
        },
        &[cand("a")],
        &opener,
    );
    assert_eq!(out.status, Status::Failed);
    assert!(out.error.unwrap().contains("refused"));
    assert!(opener.log.lock().unwrap().is_empty());
}

#[test]
fn the_first_sysadmin_login_repairs_and_the_result_names_it_without_a_password() {
    let opener = FakeOpener::new(&[
        ("sql.json:SMILE_FO", false, present(false, &[], false)),
        ("build-default:smile", true, present(false, &[], false)),
    ]);
    let out = run(
        "SMILE_BO",
        Some(4063),
        &opener,
        &["sql.json:SMILE_FO", "build-default:smile"],
    );
    assert_eq!(out.status, Status::Repaired);
    assert_eq!(out.admin.as_deref(), Some("build-default:smile"));
    assert!(out.created_user);
    assert_eq!(out.roles, ["db_datareader", "db_datawriter"]);
    assert_eq!(opener.log.lock().unwrap().len(), 4);
    let j = out.to_json();
    assert_eq!(j["ok"].as_bool(), Some(true));
    assert_eq!(j["db"].as_str(), Some("SMILE_BO"));
    assert_eq!(j["roles"][2].as_str(), Some("EXECUTE"));
}

#[test]
fn no_usable_administrator_is_a_failure_with_the_reasons() {
    let opener = FakeOpener::new(&[("a", false, present(false, &[], false))]);
    let out = run("SMILE_BO", Some(4063), &opener, &["a", "missing"]);
    assert_eq!(out.status, Status::Failed);
    let e = out.error.unwrap();
    assert!(
        e.contains("a: not sysadmin") && e.contains("missing"),
        "{e}"
    );
    let none = run("SMILE_BO", Some(4063), &opener, &[]);
    assert!(none.error.unwrap().contains("no administrator login"));
}

#[test]
fn a_failing_statement_reports_ok_false() {
    let opener = FakeOpener::new(&[("a", true, present(false, &[], false))]);
    *opener.fail_run.lock().unwrap() = true;
    let out = run("SMILE_BO", Some(4063), &opener, &["a"]);
    assert_eq!(out.status, Status::Failed);
    assert_eq!(out.to_json()["ok"].as_bool(), Some(false));
    assert!(out.reportable());
}

fn doc() -> Value {
    json!({"databases": {
        "SMILE_FO": {"connection": "Server=.\\SQLEXPRESS;Database=SMILE_FO;User Id=smile;Password=fo-pw"},
        "SMILE_POS": {"connection": "Server=.\\SQLEXPRESS;Database=SMILE_POS;User Id=svc;Password=svc-pw"},
        "SMILE_BO": {"connection": "Server=.\\SQLEXPRESS;Database=SMILE_BO;User Id=svc;Password=svc-pw"},
        "WIN": {"connection": "Server=.\\SQLEXPRESS;Database=X;Integrated Security=SSPI"}
    }})
}

#[test]
fn administrators_come_from_other_sql_logins_then_the_build_default() {
    let c = candidates(&doc(), "SMILE_BO", "svc", &|_| None, "build-pw");
    let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["sql.json:SMILE_FO", "build-default:smile"]);
    assert_eq!(c[0].config.user(), "smile");
    assert_eq!(c[0].config.database(), "master");
    assert_eq!(c[1].config.password(), "build-pw");
    assert_eq!(c[1].config.instance(), Some("SQLEXPRESS"));
}

#[test]
fn the_default_login_needs_a_password_and_is_not_the_service_login() {
    let none = candidates(&doc(), "SMILE_BO", "svc", &|_| None, "");
    assert_eq!(none.len(), 1);
    let env = |n: &str| (n == DEFAULT_PASSWORD_ENV).then(|| "env-pw".to_string());
    let with_env = candidates(&doc(), "SMILE_BO", "svc", &env, "");
    assert_eq!(with_env.last().unwrap().config.password(), "env-pw");
    let service_is_default = candidates(&doc(), "SMILE_BO", "smile", &|_| None, "build-pw");
    assert!(
        service_is_default
            .iter()
            .all(|c| !c.label.starts_with("build-default"))
    );
}

#[test]
fn the_service_user_is_the_sql_login() {
    let sql: dl_tds::Config = "Server=.;Database=X;User Id=svc;Password=p"
        .parse()
        .unwrap();
    assert_eq!(service_user(&sql), "svc");
}

// --- the module -----------------------------------------------------------------------------

struct Deny {
    open: Arc<Mutex<bool>>,
}
struct DenyConn;

impl Connection for DenyConn {
    fn ping(&mut self) -> Result<(), crate::Error> {
        Ok(())
    }
    fn is_broken(&self) -> bool {
        false
    }
    fn in_transaction(&self) -> bool {
        false
    }
    fn set_query_timeout(&mut self, _: Option<Duration>) -> Result<(), crate::Error> {
        Ok(())
    }
}

impl crate::sql::Connector for Deny {
    type Conn = DenyConn;
    fn connect(&self) -> Result<DenyConn, crate::Error> {
        if *self.open.lock().unwrap() {
            Ok(DenyConn)
        } else {
            Err(crate::Error::Sql("sql_access_denied: mssql: Cannot open database \"SMILE_BO\" requested by the login. The login failed. (number 4063, state 1, class 11, line 1)".into()))
        }
    }
}

fn module(
    status: Status,
    calls: &Arc<AtomicUsize>,
) -> (crate::sql::module::SqlModule<Deny>, Arc<Mutex<bool>>) {
    let open = Arc::new(Mutex::new(false));
    let pools = crate::sql::Pools::default();
    pools.insert(crate::sql::Pool::new(
        "SMILE_BO",
        Deny { open: open.clone() },
        crate::sql::PoolOptions {
            backoff_min: Duration::from_millis(1),
            backoff_max: Duration::from_millis(2),
            ..crate::sql::PoolOptions::default()
        },
    ));
    let calls = calls.clone();
    let m = crate::sql::module::SqlModule::new(pools).with_grant_runner(Arc::new(
        move |_, db, number, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            let repaired = status == Status::Repaired;
            Outcome {
                db: db.to_string(),
                user: "svc".into(),
                status,
                created_user: repaired,
                roles: if repaired {
                    vec!["db_datareader".into()]
                } else {
                    vec![]
                },
                execute: false,
                admin: Some("build-default:smile".into()),
                error: (status == Status::Failed)
                    .then(|| format!("no admin (error {})", number.unwrap_or(0))),
            }
        },
    ));
    (m, open)
}

#[test]
fn an_access_error_triggers_one_repair_an_hour_and_the_heartbeat_shows_it() {
    let d = TestDir::new("sql-selfgrant");
    let ctx = ModuleContext::standalone("sql", Value::Null, d.0.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut m, open) = module(Status::Repaired, &calls);
    m.check(&ctx);
    m.check(&ctx);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "once per hour per database"
    );
    let detail = &ctx.status().metrics["self_grant"]["SMILE_BO"];
    assert_eq!(detail["ok"].as_bool(), Some(true));
    assert_eq!(detail["roles"][0].as_str(), Some("db_datareader"));
    *open.lock().unwrap() = true;
    std::thread::sleep(Duration::from_millis(30));
    m.check(&ctx);
    assert_eq!(ctx.status().state.as_str(), "running");
}

#[test]
fn a_failed_repair_is_reported_with_ok_false() {
    let d = TestDir::new("sql-selfgrant-fail");
    let ctx = ModuleContext::standalone("sql", Value::Null, d.0.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut m, _) = module(Status::Failed, &calls);
    m.check(&ctx);
    let detail = &ctx.status().metrics["self_grant"]["SMILE_BO"];
    assert_eq!(detail["ok"].as_bool(), Some(false));
    assert_eq!(ctx.status().state.as_str(), "degraded");
}

#[test]
fn a_database_absent_from_the_server_does_not_degrade_the_module() {
    let d = TestDir::new("sql-selfgrant-absent");
    let ctx = ModuleContext::standalone("sql", Value::Null, d.0.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut m, _) = module(Status::Absent, &calls);
    m.check(&ctx);
    assert_eq!(ctx.status().state.as_str(), "running");
    m.check(&ctx);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn off_in_the_module_config_never_calls_the_repair() {
    let d = TestDir::new("sql-selfgrant-off");
    let ctx = ModuleContext::standalone("sql", json!({"sql_self_grant": "off"}), d.0.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut m, _) = module(Status::Repaired, &calls);
    m.check(&ctx);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(ctx.status().state.as_str(), "degraded");
}

// --- fakes ----------------------------------------------------------------------------------

fn cand(label: &str) -> Candidate {
    Candidate {
        label: label.to_string(),
        config: dl_tds::Config::new("."),
    }
}

fn run(db: &str, number: Option<i32>, opener: &FakeOpener, labels: &[&str]) -> Outcome {
    let cands: Vec<Candidate> = labels.iter().map(|l| cand(l)).collect();
    repair(
        &Request {
            db,
            user: "svc",
            number,
            setting: Setting::Auto,
            want: want(),
        },
        &cands,
        opener,
    )
}

struct FakeOpener {
    logins: Vec<(String, bool, State)>,
    opened: AtomicUsize,
    log: Arc<Mutex<Vec<String>>>,
    fail_run: Arc<Mutex<bool>>,
}

impl FakeOpener {
    fn new(logins: &[(&str, bool, State)]) -> FakeOpener {
        FakeOpener {
            logins: logins
                .iter()
                .map(|(l, s, st)| (l.to_string(), *s, st.clone()))
                .collect(),
            opened: AtomicUsize::new(0),
            log: Arc::default(),
            fail_run: Arc::default(),
        }
    }
}

struct FakeSession {
    sysadmin: bool,
    state: State,
    log: Arc<Mutex<Vec<String>>>,
    fail_run: Arc<Mutex<bool>>,
}

impl Session for FakeSession {
    fn is_sysadmin(&mut self) -> Result<bool, crate::Error> {
        Ok(self.sysadmin)
    }
    fn state(&mut self, _: &str, _: &str) -> Result<State, crate::Error> {
        Ok(self.state.clone())
    }
    fn run(&mut self, sql: &str) -> Result<(), crate::Error> {
        if *self.fail_run.lock().unwrap() {
            return Err(crate::Error::Sql("permission denied".into()));
        }
        self.log.lock().unwrap().push(sql.to_string());
        Ok(())
    }
}

impl Opener for FakeOpener {
    fn open(&self, c: &Candidate) -> Result<Box<dyn Session>, crate::Error> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let (_, sysadmin, state) = self
            .logins
            .iter()
            .find(|(l, _, _)| *l == c.label)
            .ok_or_else(|| crate::Error::Sql("login failed".into()))?;
        Ok(Box::new(FakeSession {
            sysadmin: *sysadmin,
            state: state.clone(),
            log: self.log.clone(),
            fail_run: self.fail_run.clone(),
        }))
    }
}
