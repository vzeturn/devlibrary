//! RT-2172 `pda.enroll`: what the enrol verb prints is what the agent's `pda.enroll`
//! answer reads (`dl_agent::pda_enroll_cmd::summarize`), and the one-time code never
//! reaches the console, the tool log or the queued site events.

mod bootstrap_support;
mod support;

use bootstrap_support::{FakeCloudProbe, FakeLoginProbe, FakeSqlAdmin, new_workflow};
use dl_agent::pda_enroll_cmd::summarize;
use dl_agent_pda_sync::bootstrap::workflow::EnrollArgs;
use dl_agent_pda_sync::config::codes;
use dl_agent_pda_sync::config::time::SharedClock;
use dl_agent_pda_sync::contracts::wire::site_event_sources;
use dl_agent_pda_sync::hosting::EXIT_OK;
use dl_agent_pda_sync::hosting::enroll;
use dl_agent_pda_sync::reporting::tool_run::{Console, TransportFactory};
use dl_agent_pda_sync::reporting::{ToolRun, ToolRunOptions};
use dl_agent_pda_sync::util::console::MemoryLines;
use dl_agent_pda_sync::util::ctx::Ctx;
use std::path::Path;
use std::sync::{Arc, Mutex};
use support::{FakeSyncServer, TestEnv};

struct Site {
    env: TestEnv,
    sql: FakeSqlAdmin,
    server: FakeSyncServer,
}

impl Site {
    fn new() -> Site {
        let env = TestEnv::new();
        let server = FakeSyncServer::start(env.time.clone());
        Site {
            env,
            sql: FakeSqlAdmin::new(),
            server,
        }
    }

    fn code(&self) -> String {
        self.server.with(|s| s.valid_code.clone())
    }

    /// The verb as the tool runs it; returns the exit code and stdout + stderr, as the
    /// remote attach hook hands them to `pda.enroll`.
    fn run(&self, dry_run: bool) -> (i32, String) {
        let args = EnrollArgs {
            code: (!dry_run).then(|| self.code()),
            url: Some(self.server.base.clone()),
            dry_run,
            ..EnrollArgs::default()
        };
        let out: Arc<Mutex<Vec<u8>>> = Arc::default();
        let err = MemoryLines::shared();
        let mut o = ToolRunOptions::new(site_event_sources::ENROLL, "enroll", codes::ENROLL_FAILED);
        o.data_dir = Some(self.env.dir.to_string_lossy().into_owned());
        o.temp_dir = self.env.dir.join("tmp");
        o.out = out.clone() as Console;
        o.clock = self.env.time.clone() as SharedClock;
        let none: TransportFactory = Arc::new(|_| None);
        o.transport = Some(none);
        let workflow = new_workflow(
            &self.env,
            &self.sql,
            Arc::new(FakeLoginProbe::default()),
            Arc::new(FakeCloudProbe::default()),
        );
        let stdout = Buf(out.clone());
        let exit = ToolRun::execute(o, Some(enroll::start_detail(&args)), |run| {
            enroll::run_workflow(
                &workflow,
                &self.env.paths,
                &args,
                run,
                &stdout,
                &*err,
                &Ctx::background(),
            )
        })
        .unwrap();
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.lock().unwrap()),
            err.text()
        );
        (exit, text)
    }
}

/// The console buffer as a line writer.
struct Buf(Arc<Mutex<Vec<u8>>>);

impl dl_agent_pda_sync::util::console::LineWriter for Buf {
    fn write(&self, text: &str) {
        self.0.lock().unwrap().extend_from_slice(text.as_bytes());
    }
}

/// Every file under `dir` that holds `needle` (as bytes), for the "never logged" check.
fn files_holding(dir: &Path, needle: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return hits;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            hits.extend(files_holding(&p, needle));
        } else if std::fs::read(&p)
            .is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        {
            hits.push(p.display().to_string());
        }
    }
    hits
}

#[test]
fn a_remote_enrolment_reads_enrolled_and_the_code_is_in_no_output_log_or_event() {
    let s = Site::new();
    let code = s.code();
    let (exit, text) = s.run(false);
    assert_eq!(exit, EXIT_OK, "{text}");
    assert_eq!(
        summarize(false, true, &text, Some(&code)),
        ("enrolled", vec![])
    );
    assert!(
        !text.contains(&code),
        "the console never shows the code: {text}"
    );
    assert_eq!(files_holding(&s.env.dir, &code), Vec::<String>::new());
}

#[test]
fn windows_only_authentication_reads_sql_windows_auth_only() {
    let s = Site::new();
    s.sql.st().server.integrated_security_only = true;
    let code = s.code();
    let (exit, text) = s.run(false);
    assert_ne!(exit, EXIT_OK);
    assert_eq!(
        summarize(false, false, &text, Some(&code)),
        ("failed", vec![codes::SQL_WINDOWS_AUTH_ONLY.to_string()])
    );
    assert!(!text.contains(&code));
    assert_eq!(files_holding(&s.env.dir, &code), Vec::<String>::new());
}

#[test]
fn a_dry_run_on_a_server_below_2012_reads_preflight_failed_sql_server_too_old() {
    let s = Site::new();
    s.sql.st().server.product_version = "10.50.6000.34".to_owned();
    let (exit, text) = s.run(true);
    assert_ne!(exit, EXIT_OK);
    assert_eq!(
        summarize(true, false, &text, None),
        (
            "preflight_failed",
            vec![codes::SQL_SERVER_TOO_OLD.to_string()]
        )
    );
}

#[test]
fn a_dry_run_that_passes_reads_preflight_ok() {
    let s = Site::new();
    let (exit, text) = s.run(true);
    assert_eq!(exit, EXIT_OK, "{text}");
    assert_eq!(summarize(true, true, &text, None), ("preflight_ok", vec![]));
}
