//! The module against the fake hub and the fake repository: poll → running, 401 →
//! degraded, the Go queue import and a prompt stop with a job in flight.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dl_agent::supervisor::{ModuleContext, ModuleState};
use dl_json::Value;

use super::settings::Settings;
use super::{LEGACY_MARKER, NAME, QUEUE_FILE, Wiring, run_configured, usable};
use crate::config::{self, LocalConfig};
use crate::jobqueue::FileQueue;
use crate::jobqueue::tests::temp_dir;
use crate::reconcile::tests::{FakeRepo, day, save_job};
use crate::run::Timings;
use crate::run::tests::{Hub, fast, holding_hub};
use crate::sqlreg::SqlMode;

fn write_config(dir: &Path, hub_url: &str) -> PathBuf {
    let path = dir.join("config.json");
    let body = format!(
        r#"{{"hubUrl":"{hub_url}","hotelId":"h1","token":"tok","instanceId":"i-1",
            "sql":{{"server":".","database":"SMILE_FO","trustedConnection":true}}}}"#
    );
    std::fs::write(&path, body).expect("write config");
    path
}

fn load(path: &Path) -> LocalConfig {
    config::load(path).expect("load").expect("config")
}

struct Started {
    ctx: ModuleContext,
    h: Option<JoinHandle<Result<(), dl_agent::Error>>>,
}

impl Started {
    fn stop(&mut self) -> Duration {
        let t = Instant::now();
        self.ctx.stop().stop();
        if let Some(h) = self.h.take() {
            h.join().expect("module thread").expect("module result");
        }
        t.elapsed()
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if self.h.is_some() && !std::thread::panicking() {
            self.stop();
        }
    }
}

fn start(dir: &Path, hub_url: &str, repo: &Arc<FakeRepo>, grace: Duration) -> Started {
    start_with(dir, hub_url, repo, grace, fast())
}

fn start_with(
    dir: &Path,
    hub_url: &str,
    repo: &Arc<FakeRepo>,
    grace: Duration,
    timings: Timings,
) -> Started {
    let path = write_config(dir, hub_url);
    let cfg = load(&path);
    let ctx = ModuleContext::standalone(NAME, Value::Null, dir.join("data"));
    let c = ctx.clone();
    let repo = repo.clone();
    let h = std::thread::spawn(move || {
        let w = Wiring {
            repo,
            timings,
            grace,
        };
        run_configured(&c, &cfg, &path, w)
    });
    Started { ctx, h: Some(h) }
}

fn wait_for(ctx: &ModuleContext, what: &str, cond: impl Fn(&ModuleContext) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if cond(ctx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}: {:?}", ctx.status());
}

fn metric(ctx: &ModuleContext, k: &str) -> i64 {
    ctx.status()
        .metrics
        .get(k)
        .and_then(Value::as_i64)
        .unwrap_or(-1)
}

#[test]
fn polls_applies_acks_and_runs() {
    let hub = Hub::new();
    hub.st().jobs.push(save_job());
    let repo = FakeRepo::new();
    repo.st().hotel_date = Some(day(2026, 6, 1));
    let dir = temp_dir("mod-run");
    let m = start(&dir, &hub.fake.url, &repo, Duration::from_secs(5));
    wait_for(&m.ctx, "running", |c| {
        c.status().state == ModuleState::Running
    });
    wait_for(&m.ctx, "ack metric", |c| metric(c, "jobs_acked") == 1);
    assert_eq!(hub.st().acks.len(), 1);
    assert!(hub.st().acks[0].ok);
    assert_eq!(repo.st().inserted.len(), 1);
    assert_eq!(metric(&m.ctx, "jobs_polled"), 1);
    assert_eq!(metric(&m.ctx, "queue_depth"), 0);
    let ua = hub
        .fake
        .reqs
        .lock()
        .expect("reqs")
        .iter()
        .find_map(|r| r.header("x-agent-version").map(str::to_owned));
    assert_eq!(ua.as_deref(), Some(super::agent_version_header().as_str()));
    assert!(super::agent_version_header().starts_with("dl-agent-"));
}

#[test]
fn unauthorized_hub_degrades_and_reports() {
    let hub = Hub::new();
    hub.st().unauthorized = true;
    let repo = FakeRepo::new();
    let dir = temp_dir("mod-401");
    let m = start(&dir, &hub.fake.url, &repo, Duration::from_secs(5));
    wait_for(&m.ctx, "degraded", |c| {
        let s = c.status();
        s.state == ModuleState::Degraded && s.detail.contains("401")
    });
}

#[test]
fn stops_promptly_with_a_job_in_flight_and_keeps_it_queued() {
    let hub = Hub::new();
    hub.st().jobs.push(save_job());
    let repo = FakeRepo::new();
    repo.st().hotel_date = Some(day(2026, 6, 1));
    repo.st().insert_delay = Duration::from_secs(3);
    let dir = temp_dir("mod-stop");
    let mut m = start(&dir, &hub.fake.url, &repo, Duration::from_millis(300));
    wait_for(&m.ctx, "job queued", |c| metric(c, "jobs_polled") == 1);
    let took = m.stop();
    assert!(took < Duration::from_secs(2), "stop took {took:?}");
    assert!(hub.st().acks.is_empty(), "no ack before the job finished");
    let q = FileQueue::open(&dir.join("data").join(NAME).join(QUEUE_FILE)).expect("queue");
    assert_eq!(
        q.pending().len(),
        1,
        "the unfinished job stays in the durable queue"
    );
}

#[test]
fn imports_the_go_queue_once() {
    let hub = Hub::new();
    let repo = FakeRepo::new();
    repo.st().hotel_date = Some(day(2026, 6, 1));
    let dir = temp_dir("mod-legacy");
    {
        let go = FileQueue::open(&dir.join(QUEUE_FILE)).expect("go queue");
        go.enqueue(&save_job()).expect("enqueue");
    }
    let m = start(&dir, &hub.fake.url, &repo, Duration::from_secs(5));
    wait_for(&m.ctx, "imported job acked", |c| {
        metric(c, "jobs_acked") == 1
    });
    assert_eq!(hub.st().acks[0].job_id, save_job().job_id);
    assert!(dir.join("data").join(NAME).join(LEGACY_MARKER).exists());
}

/// What a hotel running dl-agent 1.3.105 (modules sys, sql, hotellink) has on disk: the install script's
/// HL config.json, the module's queue.jsonl and the remote config section. The release that folds the
/// module's SQL into the op registry loads all three unchanged and keeps `sql_mode` at `legacy`.
#[test]
fn recorded_1_3_105_install_loads_unchanged() {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/install-1.3.105/"
    );
    let dir = temp_dir("rec-105");
    let read = |f: &str| std::fs::read_to_string(format!("{FIXTURE}{f}")).expect("fixture");

    // The remote config the hub sent to 1.3.105: no sql_mode key.
    let remote = dl_json::parse(&read("remote-config.json")).expect("remote config");
    let section = &remote["modules"]["hotellink"];
    assert!(
        section.get("sql_mode").is_none(),
        "1.3.105 never wrote sql_mode"
    );
    let settings = Settings::from_config(section);
    assert_eq!(
        settings.sql_mode,
        SqlMode::Legacy,
        "an old section runs the legacy SQL path"
    );
    assert_eq!(
        settings.config_path,
        PathBuf::from("C:\\ProgramData\\SMILE-HL-Agent\\config.json")
    );

    // The HL config.json: same fields, same meaning; the extras the module does not use survive.
    let path = dir.join("config.json");
    std::fs::write(&path, read("config.json")).expect("write config");
    let cfg = config::load(&path).expect("loads").expect("present");
    assert_eq!(cfg.problem(), None);
    assert_eq!(cfg.hub_url, "https://hub.example-hl.test");
    assert_eq!(
        cfg.hub_url_fallbacks,
        vec!["https://hub2.example-hl.test".to_owned()]
    );
    assert_eq!(
        (cfg.hotel_id.as_str(), cfg.instance_id.as_str()),
        ("h1", "inst-0001")
    );
    assert_eq!(cfg.token, "tok-1.3.105-fixture");
    assert_eq!(cfg.sql.server, ".");
    assert_eq!(cfg.sql.database, "SMILE_FO");
    assert_eq!(cfg.sql.user, "hlagent");
    assert_eq!(cfg.sql.password, "pw-1.3.105-fixture");
    let rewritten =
        dl_json::parse(&std::fs::read_to_string(&path).expect("read back")).expect("json");
    assert_eq!(rewritten["ui"]["listen"].as_str(), Some("127.0.0.1:8088"));
    assert_eq!(rewritten["update"]["channel"].as_str(), Some("stable"));
    assert_eq!(rewritten["configToken"].as_str(), Some("cfg-fixture"));
    // A second load (secrets now sealed) reads the same config.
    assert_eq!(config::load(&path).expect("again").expect("present"), cfg);
    // The module builds its repository from it in the default mode.
    assert!(usable(&path, SqlMode::Legacy).is_ok());

    // The queue the old binary left: pending, applied and acked entries read the same.
    let queue_path = dir.join(QUEUE_FILE);
    std::fs::write(&queue_path, read("queue.jsonl")).expect("write queue");
    let q = FileQueue::open(&queue_path).expect("open the old queue");
    let ids = |v: Vec<crate::jobqueue::Entry>| v.into_iter().map(|e| e.job_id).collect::<Vec<_>>();
    assert_eq!(ids(q.pending()), vec!["0000000000001001-123457".to_owned()]);
    assert_eq!(ids(q.unacked()), vec!["0000000000001002-123458".to_owned()]);
    assert_eq!(q.depth(), 2, "the acked job is not counted");
    q.mark_acked("0000000000001002-123458")
        .expect("ack replay still works");
    assert_eq!(q.depth(), 1);
}

#[test]
fn not_configured_reasons() {
    let dir = temp_dir("mod-cfg");
    let missing = dir.join("none.json");
    assert!(
        usable(&missing, SqlMode::Legacy)
            .err()
            .unwrap_or_default()
            .starts_with("not configured: no config")
    );
    let path = dir.join("config.json");
    std::fs::write(&path, r#"{"hubUrl":"http://x","hotelId":"h1","token":""}"#).expect("write");
    let e = usable(&path, SqlMode::Legacy).err().unwrap_or_default();
    assert!(e.starts_with("not configured: config has no token"), "{e}");
}

/// The hub holds the 25 s long poll open; the stop cuts it and the runner thread (with its
/// loop threads) ends long before the 10 s grace, so `run_configured` returns in < 2 s.
#[test]
fn stop_cuts_the_long_poll_and_ends_the_runner_threads() {
    let (hub, polls, release) = holding_hub();
    let repo = FakeRepo::new();
    let dir = temp_dir("mod-longpoll");
    let timings = Timings {
        poll_wait_sec: 25,
        ..fast()
    };
    let mut m = start_with(&dir, &hub.url, &repo, Duration::from_secs(10), timings);
    let end = Instant::now() + Duration::from_secs(10);
    while polls.load(Ordering::SeqCst) == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(polls.load(Ordering::SeqCst), 1, "one poll held open");
    std::thread::sleep(Duration::from_millis(300));
    let took = m.stop();
    release.store(true, Ordering::SeqCst);
    assert!(took < Duration::from_secs(2), "stop took {took:?}");
    assert_eq!(polls.load(Ordering::SeqCst), 1, "no poll after the stop");
}
