//! Tests of `iis.maintenance` (RT-2172) with a fake IIS and a fake guard.

use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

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

const SITE: &str = "MM-PDA";
const DIR: &str = "C:\\inetpub\\pda";

#[derive(Default)]
struct Iis {
    files: RefCell<BTreeMap<String, String>>,
    pool: RefCell<String>,
    log: RefCell<Vec<String>>,
    fail_stop: bool,
    shared: bool,
}

impl Iis {
    fn new(pool: &str) -> Iis {
        Iis {
            pool: RefCell::new(pool.to_string()),
            ..Iis::default()
        }
    }
    fn file(&self) -> String {
        Path::new(DIR)
            .join(OFFLINE_FILE)
            .to_string_lossy()
            .into_owned()
    }
}

impl IisControl for Iis {
    fn site(&self, name: &str) -> Option<SiteRef> {
        name.eq_ignore_ascii_case(SITE).then(|| SiteRef {
            physical_path: DIR.into(),
            app_pool: "PdaPool".into(),
            pool_shared: self.shared,
        })
    }
    fn read_file(&self, path: &Path) -> Option<String> {
        self.files
            .borrow()
            .get(&path.to_string_lossy().into_owned())
            .cloned()
    }
    fn write_file(&self, path: &Path, text: &str) -> Result<(), String> {
        self.log.borrow_mut().push("write".into());
        self.files
            .borrow_mut()
            .insert(path.to_string_lossy().into_owned(), text.into());
        Ok(())
    }
    fn remove_file(&self, path: &Path) -> Result<(), String> {
        self.log.borrow_mut().push("remove".into());
        self.files
            .borrow_mut()
            .remove(&path.to_string_lossy().into_owned());
        Ok(())
    }
    fn pool_state(&self, _: &str) -> Option<String> {
        Some(self.pool.borrow().clone())
    }
    fn stop_pool(&self, _: &str) -> Result<(), String> {
        self.log.borrow_mut().push("stop".into());
        if self.fail_stop {
            return Err("access denied".into());
        }
        *self.pool.borrow_mut() = "Stopped".into();
        Ok(())
    }
    fn start_pool(&self, _: &str) -> Result<(), String> {
        self.log.borrow_mut().push("start".into());
        *self.pool.borrow_mut() = "Started".into();
        Ok(())
    }
}

struct Counts {
    open_checks: Result<u64, String>,
    kds: Result<u64, String>,
    asked: RefCell<u32>,
}

impl Counts {
    fn new(open_checks: u64, kds: u64) -> Counts {
        Counts {
            open_checks: Ok(open_checks),
            kds: Ok(kds),
            asked: RefCell::new(0),
        }
    }
}

impl Guard for Counts {
    fn count(&self, sql: &str) -> Result<u64, String> {
        *self.asked.borrow_mut() += 1;
        if sql == crate::iis_maint_queries::OPEN_CHECKS {
            self.open_checks.clone()
        } else if sql == crate::iis_maint_queries::KDS_TICKETS {
            self.kds.clone()
        } else {
            Err("unknown query".into())
        }
    }
}

fn call(mode: &str, ctl: &Iis, guard: &Counts) -> (bool, Value, Vec<String>) {
    let audit = RefCell::new(Vec::<String>::new());
    let (ok, out) = handle(&json!({"mode": mode, "site": SITE}), ctl, guard, &|a, d| {
        audit.borrow_mut().push(format!("{a}: {d}"))
    });
    (ok, dl_json::parse(&out).unwrap(), audit.into_inner())
}

#[test]
fn contract_fixture_args_are_taken_and_the_answer_has_the_fixture_keys() {
    let (args, sample) = contract(KIND);
    assert_eq!(parse(&args).unwrap().site, SITE);
    let (ok, out) = handle(&args, &Iis::new("Started"), &Counts::new(0, 0), &|_, _| {});
    assert!(ok);
    assert_eq!(keys(&dl_json::parse(&out).unwrap()), keys(&sample));
}

#[test]
fn on_with_no_open_check_and_no_kds_ticket_writes_the_page_and_stops_the_pool() {
    let iis = Iis::new("Started");
    let (ok, v, audit) = call("on", &iis, &Counts::new(0, 0));
    assert!(ok, "{v}");
    assert_eq!(v["state"].as_str(), Some("on"));
    assert_eq!(v["changed"].as_bool(), Some(true));
    assert_eq!(v["guard"]["open_checks"].as_u64(), Some(0));
    assert_eq!(v["guard"]["kds_tickets"].as_u64(), Some(0));
    assert_eq!(*iis.log.borrow(), ["write", "stop"]);
    assert!(iis.files.borrow()[&iis.file()].contains(MARKER));
    assert_eq!(audit.len(), 1);
    assert!(
        audit[0].starts_with("done: site=MM-PDA mode=on"),
        "{audit:?}"
    );
}

#[test]
fn on_is_refused_with_an_open_check_and_touches_nothing() {
    let iis = Iis::new("Started");
    let (ok, v, audit) = call("on", &iis, &Counts::new(2, 0));
    assert!(!ok);
    assert_eq!(v["state"].as_str(), Some("refused"));
    assert_eq!(v["code"].as_str(), Some("OPEN_CHECKS"));
    assert_eq!(v["guard"]["open_checks"].as_u64(), Some(2));
    assert!(iis.log.borrow().is_empty());
    assert!(audit[0].starts_with("refused:"), "{audit:?}");
}

#[test]
fn on_is_refused_with_an_open_kds_ticket() {
    let iis = Iis::new("Started");
    let (ok, v, _) = call("on", &iis, &Counts::new(0, 3));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("KDS_TICKETS"));
    assert!(iis.log.borrow().is_empty());
}

#[test]
fn a_guard_that_cannot_be_read_refuses_instead_of_assuming_zero() {
    let iis = Iis::new("Started");
    let mut g = Counts::new(0, 0);
    g.kds = Err("invalid column IsDone".into());
    let (ok, v, _) = call("on", &iis, &g);
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("GUARD_UNREADABLE"));
    assert!(v["guard"]["kds_tickets"].is_null());
    assert!(iis.log.borrow().is_empty());
}

#[test]
fn on_twice_is_idempotent_and_skips_the_guard() {
    let iis = Iis::new("Started");
    assert!(call("on", &iis, &Counts::new(0, 0)).0);
    iis.log.borrow_mut().clear();
    let g = Counts::new(9, 9);
    let (ok, v, _) = call("on", &iis, &g);
    assert!(ok, "{v}");
    assert_eq!(v["changed"].as_bool(), Some(false));
    assert_eq!(
        *g.asked.borrow(),
        0,
        "an already-offline site needs no guard"
    );
    assert!(iis.log.borrow().is_empty());
}

#[test]
fn off_removes_our_page_and_starts_the_pool_and_twice_changes_nothing() {
    let iis = Iis::new("Started");
    assert!(call("on", &iis, &Counts::new(0, 0)).0);
    iis.log.borrow_mut().clear();
    let (ok, v, _) = call("off", &iis, &Counts::new(5, 5));
    assert!(ok, "{v}");
    assert_eq!(v["state"].as_str(), Some("off"));
    assert_eq!(v["changed"].as_bool(), Some(true));
    assert_eq!(*iis.log.borrow(), ["remove", "start"]);
    assert!(iis.files.borrow().is_empty());
    iis.log.borrow_mut().clear();
    let (ok, v, _) = call("off", &iis, &Counts::new(5, 5));
    assert!(ok);
    assert_eq!(v["changed"].as_bool(), Some(false));
    assert!(iis.log.borrow().is_empty());
}

#[test]
fn a_page_someone_else_put_there_is_never_overwritten_or_removed() {
    let iis = Iis::new("Started");
    iis.files
        .borrow_mut()
        .insert(iis.file(), "<html>their page</html>".into());
    for mode in ["on", "off"] {
        let (ok, v, _) = call(mode, &iis, &Counts::new(0, 0));
        assert!(!ok);
        assert_eq!(v["code"].as_str(), Some("FOREIGN_APP_OFFLINE"));
    }
    assert!(iis.log.borrow().is_empty());
    assert_eq!(iis.files.borrow()[&iis.file()], "<html>their page</html>");
}

#[test]
fn off_never_starts_a_pool_it_did_not_stop() {
    // Stopped by someone else: no marked page, so we leave it alone.
    let iis = Iis::new("Stopped");
    let (ok, v, _) = call("off", &iis, &Counts::new(0, 0));
    assert!(ok, "{v}");
    assert_eq!(v["changed"].as_bool(), Some(false));
    assert!(iis.log.borrow().is_empty());
}

#[test]
fn off_after_a_half_done_on_removes_our_page_and_starts_the_pool_it_stopped() {
    let iis = Iis::new("Stopped");
    iis.files.borrow_mut().insert(iis.file(), PAGE.into());
    let (ok, v, _) = call("off", &iis, &Counts::new(0, 0));
    assert!(ok, "{v}");
    assert_eq!(*iis.log.borrow(), ["remove", "start"]);
    // Our page but the pool is still running (the stop never happened): only the page goes.
    let iis = Iis::new("Started");
    iis.files.borrow_mut().insert(iis.file(), PAGE.into());
    assert!(call("off", &iis, &Counts::new(0, 0)).0);
    assert_eq!(*iis.log.borrow(), ["remove"]);
}

#[test]
fn on_is_refused_when_another_site_shares_the_pool() {
    let mut iis = Iis::new("Started");
    iis.shared = true;
    let g = Counts::new(0, 0);
    let (ok, v, _) = call("on", &iis, &g);
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("POOL_SHARED"));
    assert!(iis.log.borrow().is_empty());
    assert_eq!(*g.asked.borrow(), 0);
    // Taking a shared pool's site out of maintenance is never blocked.
    assert!(call("off", &iis, &g).0);
}

#[test]
fn a_pool_that_will_not_stop_is_reported_and_the_page_stays_for_the_retry() {
    let mut iis = Iis::new("Started");
    iis.fail_stop = true;
    let (ok, v, _) = call("on", &iis, &Counts::new(0, 0));
    assert!(!ok);
    assert_eq!(v["code"].as_str(), Some("POOL_STOP_FAILED"));
    assert!(
        !v.to_string().contains("access denied"),
        "tool text stays on the machine"
    );
}

#[test]
fn unknown_site_and_bad_arguments_are_refused() {
    let iis = Iis::new("Started");
    let audit = RefCell::new(0);
    let (ok, out) = handle(
        &json!({"mode": "on", "site": "Nope"}),
        &iis,
        &Counts::new(0, 0),
        &|_, _| *audit.borrow_mut() += 1,
    );
    assert!(!ok);
    assert!(out.contains("SITE_NOT_FOUND"));
    for bad in [
        json!({"mode": "maybe", "site": SITE}),
        json!({"mode": "on"}),
        json!({"mode": "on", "site": "-x"}),
        json!({"mode": "on", "site": "a\"b"}),
        json!({"site": SITE}),
    ] {
        let (ok, out) = handle(&bad, &iis, &Counts::new(0, 0), &|_, _| {});
        assert!(!ok, "{bad}");
        assert!(out.contains("BAD_ARGUMENTS"), "{out}");
    }
    assert_eq!(*audit.borrow(), 1);
    assert!(iis.log.borrow().is_empty());
}
