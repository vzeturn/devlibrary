//! The dl-agent module: runs the PMS site agent (enroll, token, stream, the executor over
//! the SMILE databases and its op journal) under [`dl_agent::supervisor::Module`]. The
//! SMILE databases come from the core's `sql.json` first (auth mode, sealed password, TLS
//! rung), then from `databases.json` in the agent's state directory.
//!
//! The module is opt-in (`modules.pms-site.enabled = true`). Without an identity and
//! without an enrollment code it stays degraded ("not enrolled") and looks again every
//! 30 s; it does not fail and restart. The agent runs on a worker thread; the module
//! thread answers commands, publishes metrics and health, and on `stop` cancels the
//! worker, which gives in-flight ops up to 5 s, closes the stream with 1000 and ends.
//!
//! A terminal stop from the cloud (superseded, revoked, contract unsupported, refused
//! enrollment) parks the module degraded with the next step; it runs again once the
//! config file or `identity.json` changes, or on `pms.reconnect`.

pub mod binding;
pub mod commands;
pub mod lane;
pub mod prepare;
pub mod selftest;
pub mod settings;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dl_agent::Error;
use dl_agent::command::Command;
use dl_agent::report::Severity;
use dl_agent::supervisor::{Factory, Module, ModuleContext};
use dl_json::{Map, Value};

use crate::agent::{self, AgentError, Deps};
use crate::config::Config;
use crate::conn::ConnError;
use crate::ctx::Ctx;
use crate::db;
use crate::exec::Executor;
use crate::log::{self, Logger};
use crate::telemetry::{self, Health, Level, Telemetry};
use crate::wire;
use binding::Binding;
use commands::{Answer, CtxReporter, answer, publish_metrics};
use lane::{Lane, LaneState};
use prepare::{Fingerprint, Prepared, fingerprint, prepare};
use settings::Settings;

/// How long a lane that failed waits before it starts again.
const LANE_RESTART: Duration = Duration::from_secs(5);
/// The module name: config section, report module and command target.
pub const NAME: &str = "pms-site";
/// The stream counts as down once it has been reconnecting this long (one back-off cycle).
pub const DOWN_AFTER: Duration = wire::BACKOFF_MAX;

/// How often the module thread answers commands and publishes metrics and health.
const TICK: Duration = Duration::from_millis(250);
/// How often a waiting or parked module looks at the config again.
const RECHECK: Duration = Duration::from_secs(30);
/// How long a stop waits for the worker (in-flight grace 5 s + close handshake 2 s),
/// below the supervisor's 10 s.
const WORKER_STOP_WAIT: Duration = Duration::from_secs(8);

/// Parts a test or an embedding host can replace; `None` takes the production default.
#[derive(Clone, Default)]
pub struct Hooks {
    /// The op executor (default: SQL over the SMILE databases); it runs behind the journal.
    pub exec: Option<Arc<dyn Executor>>,
    /// The HTTP client for enroll, token and stream (default: OS TLS, env proxy).
    pub http: Option<Arc<dl_http::Client>>,
    /// The reconnect back-off (default: 1, 2, 4 … 30 s with jitter).
    pub backoff: Option<fn(u32) -> Duration>,
    /// How often the bindings directory is looked at (default 30 s).
    pub rescan: Option<Duration>,
}

/// The SMILE PMS site module.
#[derive(Default)]
pub struct PmsSiteModule {
    hooks: Hooks,
}

/// The factory to register with `App::module`.
pub fn pms_site_module() -> Factory {
    pms_site_module_with(Hooks::default())
}

/// [`pms_site_module`] with replaced parts.
pub fn pms_site_module_with(hooks: Hooks) -> Factory {
    Arc::new(move || {
        Box::new(PmsSiteModule {
            hooks: hooks.clone(),
        }) as Box<dyn Module>
    })
}

/// The `hello` agent version: `dl-agent-<version>`, at most 32 characters.
pub fn hello_version() -> String {
    format!("dl-agent-{}", dl_agent::agent_version())
        .chars()
        .take(32)
        .collect()
}

/// How a cycle ended.
enum End {
    /// `ctx.stop()`.
    Stopped,
    /// `pms.reconnect`.
    Restart,
    /// A terminal stop: wait for a change.
    Park(String),
}

/// What an idle module watches for.
enum Watch {
    /// The prepare outcome (not enrolled, config invalid).
    Prepare,
    /// The config and identity files (after a terminal stop).
    Files(Box<Config>, Fingerprint),
}

/// A binding that runs.
struct Running {
    lane: Lane,
    thread: Option<JoinHandle<Result<(), Error>>>,
    restart_at: Option<Instant>,
}

impl Module for PmsSiteModule {
    fn name(&self) -> &str {
        NAME
    }

    fn enabled_by_default(&self) -> bool {
        false
    }

    /// Runs one lane per binding (ADR 0012). Each lane is the single-cloud agent of before with
    /// its own config, state, key, identity, journal and stream; this thread starts and stops
    /// lanes as bindings appear and disappear, routes commands (`args.binding`, default: the
    /// `default` binding, else the first) and publishes the combined status.
    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        let base = Settings::from_config(ctx.config());
        let mut lanes: BTreeMap<String, Running> = BTreeMap::new();
        let mut next_scan = Instant::now();
        let rescan = self.hooks.rescan.unwrap_or(RECHECK);
        loop {
            if Instant::now() >= next_scan {
                next_scan = Instant::now() + rescan;
                self.reconcile(ctx, &base, &mut lanes);
            }
            self.supervise(ctx, &mut lanes);
            route(ctx, &lanes);
            publish(ctx, &lanes);
            if ctx.stop().wait_timeout(TICK) {
                break;
            }
        }
        for r in lanes.values() {
            r.lane.stop.cancel();
        }
        let deadline = Instant::now() + WORKER_STOP_WAIT;
        for r in lanes.values_mut() {
            if let Some(t) = r.thread.take() {
                while !t.is_finished() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(20));
                }
                if t.is_finished() {
                    let _ = t.join();
                }
            }
        }
        Ok(())
    }
}

impl PmsSiteModule {
    /// Starts the lanes of new bindings and stops the lanes of removed ones.
    fn reconcile(
        &self,
        ctx: &ModuleContext,
        base: &Settings,
        lanes: &mut BTreeMap<String, Running>,
    ) {
        let found: Vec<Binding> =
            binding::discover(base, &|k| std::env::var(k).unwrap_or_default());
        lanes.retain(|name, r| {
            let keep = found.iter().any(|b| &b.name == name);
            if !keep {
                r.lane.stop.cancel();
                // The thread finishes by itself; it is not waited for here.
            }
            keep
        });
        for b in found {
            if lanes.contains_key(&b.name) {
                continue;
            }
            let lane = Lane::new(&b.name, ctx.clone(), b.settings);
            let thread = self.spawn_lane(&lane, &b.name);
            lanes.insert(
                b.name,
                Running {
                    lane,
                    thread,
                    restart_at: None,
                },
            );
        }
    }

    fn spawn_lane(&self, lane: &Lane, name: &str) -> Option<JoinHandle<Result<(), Error>>> {
        let (hooks, l) = (self.hooks.clone(), lane.clone());
        let spawned = thread::Builder::new()
            .name(format!("pms-site-{name}"))
            .spawn(move || PmsSiteModule { hooks }.run_lane(&l));
        match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                lane.set_degraded(&format!("start the binding: {e}"));
                None
            }
        }
    }

    /// Notices lanes that ended on their own and starts them again after a pause.
    fn supervise(&self, ctx: &ModuleContext, lanes: &mut BTreeMap<String, Running>) {
        for (name, r) in lanes.iter_mut() {
            let ended = r.thread.as_ref().is_some_and(JoinHandle::is_finished);
            if ended && let Some(t) = r.thread.take() {
                let why = match t.join() {
                    Err(_) => "the binding thread panicked".to_owned(),
                    Ok(Err(e)) => e.to_string(),
                    Ok(Ok(())) => "the binding ended unexpectedly".to_owned(),
                };
                let mut m = Map::new();
                m.insert("binding", name.as_str());
                ctx.report(Severity::Error, "pms_binding_failed", &why, m);
                r.lane.set_degraded(&format!(
                    "failed: {why}; restarting in {} s",
                    LANE_RESTART.as_secs()
                ));
                r.restart_at = Some(Instant::now() + LANE_RESTART);
            }
            if r.thread.is_none()
                && let Some(at) = r.restart_at
                && Instant::now() >= at
            {
                r.restart_at = None;
                r.thread = self.spawn_lane(&r.lane, name);
            }
        }
    }

    /// One binding's loop: wait for an enrolment, run cycles, park on a terminal stop.
    fn run_lane(&mut self, lane: &Lane) -> Result<(), Error> {
        let settings = lane.settings.clone();
        let named = (lane.name != binding::DEFAULT).then(|| lane.name.clone());
        let reporter = Arc::new(CtxReporter::new(lane.module.clone(), named));
        let tel = Arc::new(Telemetry::new(Some(reporter)));
        loop {
            let (detail, watch) = match prepare(&settings) {
                Prepared::Ready(cfg) => match self.cycle(lane, &cfg, &tel)? {
                    End::Stopped => return Ok(()),
                    End::Restart => continue,
                    End::Park(detail) => {
                        let fp = fingerprint(&cfg);
                        (detail, Watch::Files(cfg, fp))
                    }
                },
                Prepared::Waiting { detail, invalid } => {
                    if invalid {
                        let mut m = Map::new();
                        m.insert("module", NAME);
                        tel.report(Level::Error, telemetry::CODE_CONFIG_INVALID, &detail, m);
                    }
                    (detail, Watch::Prepare)
                }
            };
            if !idle(lane, &settings, &tel, &detail, &watch) {
                return Ok(());
            }
        }
    }

    /// Runs the agent on a worker thread until stop, `pms.reconnect` or its end.
    fn cycle(&self, lane: &Lane, cfg: &Config, tel: &Arc<Telemetry>) -> Result<End, Error> {
        let log = Logger::agent(log::parse_level(&cfg.log_level));
        let life = Ctx::background();
        let deps = Deps {
            log: Some(log.clone()),
            http: self.hooks.http.clone(),
            exec: self.hooks.exec.clone(),
            sql: db::shared_pools(&lane.module),
            backoff: self.hooks.backoff,
            telemetry: Some(tel.clone()),
            version: hello_version(),
            ..Deps::default()
        };
        let (wctx, wcfg) = (life.clone(), cfg.clone());
        let worker = thread::Builder::new()
            .name("pms-site-agent".into())
            .spawn(move || agent::run(&wctx, &wcfg, deps))
            .map_err(|e| Error::Io("spawn pms-site worker", e))?;
        let connecting = format!("connecting to {}", cfg.cloud_url);
        let running = format!("connected to {}", cfg.cloud_url);
        let end = loop {
            let detail = match tel.health(DOWN_AFTER) {
                Health::Up => {
                    lane.set_running(&running);
                    running.clone()
                }
                Health::Down { for_secs, reason } => {
                    let d = format!("reconnecting for {for_secs} s: {reason}");
                    lane.set_degraded(&d);
                    d
                }
                Health::Pending => connecting.clone(),
            };
            publish_metrics(lane, tel);
            let mut restart = false;
            while let Some(cmd) = lane.next_command() {
                restart |= answer(lane, &cmd, tel, &detail) == Answer::Reconnect;
            }
            if restart {
                break Some(End::Restart);
            }
            if worker.is_finished() {
                break None;
            }
            if lane.stopped_within(TICK) {
                break Some(End::Stopped);
            }
        };
        life.cancel();
        let Some(end) = end else {
            return outcome(tel, worker.join());
        };
        finish(worker, &log);
        publish_metrics(lane, tel);
        Ok(end)
    }
}

/// Hands each command to its binding's lane: `args.binding`, else the default binding, else
/// the first one.
fn route(ctx: &ModuleContext, lanes: &BTreeMap<String, Running>) {
    let peers: Vec<(String, String)> = lanes
        .iter()
        .map(|(n, r)| (n.clone(), r.lane.snapshot().1))
        .collect();
    for r in lanes.values() {
        r.lane.set_peers(peers.clone());
    }
    while let Some(cmd) = ctx.next_command() {
        let want = cmd.args.get("binding").and_then(Value::as_str);
        let target = match want {
            Some(n) => lanes.get(n),
            None => lanes
                .get(binding::DEFAULT)
                .or_else(|| lanes.values().next()),
        };
        match target {
            Some(r) => r.lane.push_command(Command { ..cmd }),
            None => {
                let known: Vec<&str> = lanes.keys().map(String::as_str).collect();
                ctx.complete(
                    &cmd.id,
                    false,
                    &format!(
                        "unknown binding {:?}; known: {}",
                        want.unwrap_or(""),
                        known.join(", ")
                    ),
                );
            }
        }
    }
}

/// The module's state and metrics from the lanes'. One binding passes its status through
/// unchanged; several: running when all are, degraded when any is, each with its name.
fn publish(ctx: &ModuleContext, lanes: &BTreeMap<String, Running>) {
    let snaps: Vec<(&String, LaneState, String, Map)> = lanes
        .iter()
        .map(|(n, r)| {
            let (s, d, m) = r.lane.snapshot();
            (n, s, d, m)
        })
        .collect();
    let single = snaps.len() == 1;
    for (n, _, _, m) in &snaps {
        let prefix = if single || n.as_str() == binding::DEFAULT {
            String::new()
        } else {
            format!("{n}.")
        };
        for (k, v) in m.iter() {
            ctx.set_metric(&format!("{prefix}{k}"), v.clone());
        }
    }
    if single {
        if let Some((_, state, detail, _)) = snaps.first() {
            match state {
                LaneState::Running => ctx.set_running(detail),
                LaneState::Degraded => ctx.set_degraded(detail),
                LaneState::Starting => {}
            }
        }
        return;
    }
    let bad: Vec<String> = snaps
        .iter()
        .filter(|(_, s, _, _)| *s == LaneState::Degraded)
        .map(|(n, _, d, _)| format!("{n}: {d}"))
        .collect();
    if !bad.is_empty() {
        ctx.set_degraded(&bad.join("; "));
    } else if snaps.iter().all(|(_, s, _, _)| *s == LaneState::Running) {
        let ok: Vec<String> = snaps
            .iter()
            .map(|(n, _, d, _)| format!("{n}: {d}"))
            .collect();
        ctx.set_running(&ok.join("; "));
    }
}

/// Waits briefly for the worker after a cancel; one still inside a blocking call is left to
/// finish it.
fn finish(worker: JoinHandle<Result<(), AgentError>>, log: &Logger) {
    let deadline = Instant::now() + WORKER_STOP_WAIT;
    while !worker.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if !worker.is_finished() {
        log.warn("agent.module.worker_still_finishing", &[]);
        return;
    }
    match worker.join() {
        Err(_) => log.error("agent.module.worker_panicked", &[]),
        Ok(Err(e)) => log.warn(
            "agent.module.worker_ended",
            crate::attrs!["reason" => e.to_string()],
        ),
        Ok(Ok(())) => log.info("agent.module.stopped", &[]),
    }
}

/// What a worker that ended on its own means for the module.
fn outcome(tel: &Telemetry, res: thread::Result<Result<(), AgentError>>) -> Result<End, Error> {
    let err = match res {
        Err(_) => return Err(Error::Module("pms-site agent thread panicked".into())),
        Ok(Ok(())) => return Err(Error::Module("pms-site agent ended unexpectedly".into())),
        Ok(Err(e)) => e,
    };
    let (code, reason, next) = match &err {
        AgentError::Stopped(c) => {
            let reason = agent::stop_reason(&err).unwrap_or("stopped");
            let code = if *c == ConnError::Revoked {
                telemetry::CODE_AUTH_FAILED
            } else {
                telemetry::CODE_STREAM_FAILED
            };
            (code, reason, agent::next_step(reason))
        }
        AgentError::EnrollRefused => (
            telemetry::CODE_AUTH_FAILED,
            "enroll_refused",
            "put a new code in enrollment_code or run dl-agent pms-enroll --force with it",
        ),
        AgentError::NotEnrolled => {
            return Ok(End::Park(format!("not enrolled: {err}")));
        }
        AgentError::Other(m) => return Err(Error::Module(m.clone())),
    };
    let detail = format!("{err}; {next}");
    let mut m = Map::new();
    m.insert("stop_reason", reason);
    tel.report(Level::Critical, code, &detail, m);
    Ok(End::Park(detail))
}

/// Stays degraded with `detail`, answering commands, until stop (`false`), a reconnect
/// command or a change worth a new attempt (`true`).
fn idle(lane: &Lane, settings: &Settings, tel: &Telemetry, detail: &str, watch: &Watch) -> bool {
    lane.set_degraded(detail);
    let lg = Logger::agent(log::Level::Info);
    lg.warn("agent.module.waiting", crate::attrs!["detail" => detail]);
    let mut next = Instant::now() + RECHECK;
    loop {
        publish_metrics(lane, tel);
        while let Some(cmd) = lane.next_command() {
            if answer(lane, &cmd, tel, detail) == Answer::Reconnect {
                return true;
            }
        }
        if Instant::now() >= next {
            next = Instant::now() + RECHECK;
            let changed = match watch {
                Watch::Prepare => prepare(settings).detail() != Some(detail),
                Watch::Files(cfg, fp) => fingerprint(cfg) != *fp,
            };
            if changed {
                return true;
            }
        }
        if lane.stopped_within(TICK) {
            return false;
        }
    }
}
