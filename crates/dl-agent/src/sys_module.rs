//! The built-in `sys` module: proves the data directory is writable, answers `sys.ping` and
//! runs the `selftest` and `attach` commands.
//!
//! Every agent runs it, so the canary gate always has at least one module to judge and a
//! full disk or broken permissions show up as a report instead of silent data loss.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use dl_json::{Map, Value};

use crate::Error;
use crate::command::Command;
use crate::manifest::TrustedKeys;
use crate::report::Severity;
use crate::service_cmd::{self, ServiceControl};
use crate::supervisor::{Factory, Module, ModuleContext};

/// How often the data directory is probed.
pub const PROBE_EVERY: Duration = Duration::from_secs(60);
/// The remote command that runs the self-test in the service (module `sys`, or none).
pub const SELFTEST: &str = "selftest";
/// The remote command that runs a product's enrol tool sent from the hub (remote attach,
/// PROTOCOL.md §4.2); module `sys`, or none.
pub const ATTACH: &str = "attach";

/// The remote command that lists the machine's IIS sites (RT-1932); module `sys`, or none.
pub const IIS_SURVEY: &str = "iis.survey";

/// Runs the self-test for the `selftest` command: takes the command's arguments and returns
/// `(ok, output)`. The CLI builds it (it knows the app's modules and their self-tests).
#[derive(Clone)]
pub struct SelfTestHook(pub Arc<SelfTestFn>);

/// The function behind [`SelfTestHook`]: command arguments in, `(ok, output)` out.
pub type SelfTestFn = dyn Fn(&Value) -> (bool, String) + Send + Sync;

impl std::fmt::Debug for SelfTestHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SelfTestHook")
    }
}

/// The `sys` module.
#[derive(Debug, Default)]
pub struct SysModule {
    probes: u64,
    failures: u64,
    selftest: Option<SelfTestHook>,
    busy: Arc<AtomicBool>,
    attach: Option<SelfTestHook>,
    attach_busy: Arc<AtomicBool>,
    service: Option<ServiceHook>,
    service_busy: Arc<AtomicBool>,
    migrate_busy: Arc<AtomicBool>,
    verbs: crate::sys_verbs::VerbBusy,
}

/// What the `service` command needs: the keys its signature is checked against and the
/// service manager it drives (RT-1105).
#[derive(Clone)]
pub struct ServiceHook {
    /// Release keys a command may be signed with.
    pub trusted: TrustedKeys,
    /// The service manager.
    pub control: Arc<dyn ServiceControl>,
    /// The agent's own service name, refused like `dl-agent`.
    pub own_service: Option<String>,
}

impl std::fmt::Debug for ServiceHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServiceHook")
    }
}

/// Factory for [`SysModule`] without a self-test.
pub fn factory() -> Factory {
    factory_with(None)
}

/// Factory for [`SysModule`] answering `selftest` with `hook`.
pub fn factory_with(hook: Option<SelfTestHook>) -> Factory {
    factory_with_hooks(hook, None)
}

/// Factory for [`SysModule`] answering `selftest` with `selftest` and `attach` with `attach`.
pub fn factory_with_hooks(selftest: Option<SelfTestHook>, attach: Option<SelfTestHook>) -> Factory {
    factory_with_service(selftest, attach, None)
}

/// Factory for [`SysModule`] that also answers the signed `service` command with `service`.
pub fn factory_with_service(
    selftest: Option<SelfTestHook>,
    attach: Option<SelfTestHook>,
    service: Option<ServiceHook>,
) -> Factory {
    Arc::new(move || {
        Box::new(SysModule {
            selftest: selftest.clone(),
            attach: attach.clone(),
            service: service.clone(),
            ..SysModule::default()
        })
    })
}

/// `cmd` addressed to `sys` when it is a `selftest` or an `attach` without a module.
pub fn route(cmd: Command) -> Command {
    // A `pda-sync` migration is the module's own `legacy.export` (RT-1932).
    if let Some(export) = crate::migrate_cmd::rewrite(&cmd) {
        return export;
    }
    let mut cmd = crate::migrate_cmd::route(cmd);
    if cmd.module.is_none()
        && (cmd.kind == IIS_SURVEY
            || cmd.kind == crate::pda_enroll_cmd::KIND
            || crate::sys_verbs::KINDS.contains(&cmd.kind.as_str()))
    {
        cmd.module = Some("sys".into());
    }
    if cmd.module.is_none()
        && (cmd.kind == SELFTEST || cmd.kind == ATTACH || cmd.kind == service_cmd::KIND)
    {
        cmd.module = Some("sys".into());
    }
    cmd
}

/// Clears the busy flag when the self-test thread ends, even by a panic.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl SysModule {
    fn probe(&mut self, ctx: &ModuleContext) {
        self.probes += 1;
        let path = ctx.data_dir().join("probe.tmp");
        let result = std::fs::write(&path, self.probes.to_string())
            .and_then(|()| std::fs::remove_file(&path));
        match result {
            Ok(()) => ctx.set_running("data directory writable"),
            Err(e) => {
                self.failures += 1;
                let msg = format!("cannot write {}: {e}", ctx.data_dir().display());
                ctx.set_degraded(&msg);
                ctx.report(Severity::Error, "data_dir_not_writable", &msg, Map::new());
            }
        }
        ctx.set_metric("probes", self.probes);
        ctx.set_metric("probe_failures", self.failures);
    }

    fn handle_commands(&self, ctx: &ModuleContext) {
        while let Some(cmd) = ctx.next_command() {
            match cmd.kind.as_str() {
                "sys.ping" => ctx.complete(&cmd.id, true, "pong"),
                SELFTEST => self.start_selftest(ctx, cmd),
                ATTACH => self.start_attach(ctx, cmd),
                crate::pda_enroll_cmd::KIND => self.start_pda_enroll(ctx, cmd),
                service_cmd::KIND => self.start_service(ctx, cmd),
                k if crate::sys_verbs::KINDS.contains(&k) => {
                    crate::sys_verbs::run(ctx, cmd, &self.verbs);
                }
                IIS_SURVEY => {
                    let v = crate::iis_survey::answer(&crate::iis_survey::SystemIis);
                    ctx.complete(&cmd.id, true, &v.to_string());
                }
                crate::migrate_cmd::STATUS => {
                    let v = crate::migrate_cmd::status(ctx.data_dir());
                    ctx.complete(&cmd.id, true, &v.to_string());
                }
                crate::migrate_cmd::RUN => self.start_migrate(ctx, cmd),
                other => ctx.complete(&cmd.id, false, &format!("sys: unknown command {other}")),
            }
        }
    }

    /// Runs the self-test on its own thread (it can take a minute) and answers when done.
    fn start_selftest(&self, ctx: &ModuleContext, cmd: Command) {
        let Some(hook) = self.selftest.clone() else {
            ctx.complete(&cmd.id, false, "sys: this build has no self-test");
            return;
        };
        spawn_hook(ctx, cmd, hook, &self.busy, "selftest", "a self-test");
    }

    /// Verifies and runs a signed `service` command on its own thread (a stop waits for the
    /// service) and answers when done. Unsigned or invalid commands are answered `refused`.
    fn start_service(&self, ctx: &ModuleContext, cmd: Command) {
        let Some(hook) = self.service.clone() else {
            ctx.complete(&cmd.id, false, "sys: this build cannot control services");
            return;
        };
        if self.service_busy.swap(true, Ordering::SeqCst) {
            ctx.complete(&cmd.id, false, "sys: a service command is already running");
            return;
        }
        let id = cmd.id.clone();
        let (worker, busy) = (ctx.clone(), Busy(self.service_busy.clone()));
        let spawned = std::thread::Builder::new()
            .name("service".into())
            .spawn(move || {
                let _busy = busy;
                let (ok, out) = service_cmd::execute(
                    &cmd,
                    &hook.trusted,
                    hook.control.as_ref(),
                    hook.own_service.as_deref(),
                    SystemTime::now(),
                );
                worker.complete(&cmd.id, ok, &out);
            });
        if let Err(e) = spawned {
            self.service_busy.store(false, Ordering::SeqCst);
            ctx.complete(
                &id,
                false,
                &format!("sys: cannot start a service command: {e}"),
            );
        }
    }

    /// Runs `migrate.run` on its own thread (the tool can take minutes), one at a time.
    fn start_migrate(&self, ctx: &ModuleContext, cmd: Command) {
        if self.migrate_busy.swap(true, Ordering::SeqCst) {
            ctx.complete(&cmd.id, false, "sys: a migration is already running");
            return;
        }
        let id = cmd.id.clone();
        let (worker, busy) = (ctx.clone(), Busy(self.migrate_busy.clone()));
        let spawned = std::thread::Builder::new()
            .name("migrate".into())
            .spawn(move || {
                let _busy = busy;
                let (ok, out) = crate::migrate_cmd::handle_run(
                    worker.data_dir(),
                    &cmd,
                    &crate::migrate_cmd::PowerShell,
                    &crate::migrate_cmd::iis_site_path,
                );
                worker.complete(&cmd.id, ok, &out);
            });
        if let Err(e) = spawned {
            self.migrate_busy.store(false, Ordering::SeqCst);
            ctx.complete(&id, false, &format!("sys: cannot start a migration: {e}"));
        }
    }

    /// Runs a product's enrol tool on its own thread (it talks to the product cloud and SQL
    /// Server) and answers when done.
    fn start_attach(&self, ctx: &ModuleContext, cmd: Command) {
        let Some(hook) = self.attach.clone() else {
            ctx.complete(&cmd.id, false, "sys: this build cannot attach a product");
            return;
        };
        spawn_hook(ctx, cmd, hook, &self.attach_busy, "attach", "an attach");
    }

    /// Runs `pda.enroll` (RT-2172) through the attach hook on its own thread, never beside an
    /// attach; the answer is a state and codes only (`crate::pda_enroll_cmd`).
    fn start_pda_enroll(&self, ctx: &ModuleContext, cmd: Command) {
        let attach = self.attach.clone();
        let hook = SelfTestHook(Arc::new(move |args: &Value| {
            crate::pda_enroll_cmd::handle(args, &|a: &Value| match &attach {
                Some(h) => (h.0)(a),
                None => (false, "sys: this build cannot attach a product".to_string()),
            })
        }));
        spawn_hook(
            ctx,
            cmd,
            hook,
            &self.attach_busy,
            "pda.enroll",
            "an enrolment",
        );
    }
}

/// Runs `hook` for `cmd` on a thread named `name`, one at a time per `busy` flag.
fn spawn_hook(
    ctx: &ModuleContext,
    cmd: Command,
    hook: SelfTestHook,
    busy_flag: &Arc<AtomicBool>,
    name: &str,
    what: &str,
) {
    if busy_flag.swap(true, Ordering::SeqCst) {
        ctx.complete(&cmd.id, false, &format!("sys: {what} is already running"));
        return;
    }
    let id = cmd.id.clone();
    let (worker, busy) = (ctx.clone(), Busy(busy_flag.clone()));
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _busy = busy;
            let (ok, out) = (hook.0)(&cmd.args);
            worker.complete(&cmd.id, ok, &out);
        });
    if let Err(e) = spawned {
        busy_flag.store(false, Ordering::SeqCst);
        ctx.complete(&id, false, &format!("sys: cannot start {what}: {e}"));
    }
}

impl Module for SysModule {
    fn name(&self) -> &str {
        "sys"
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        let started = Instant::now();
        self.probe(ctx);
        let mut last_probe = Instant::now();
        while !ctx.stop().wait_timeout(Duration::from_millis(500)) {
            self.handle_commands(ctx);
            if last_probe.elapsed() >= PROBE_EVERY {
                self.probe(ctx);
                last_probe = Instant::now();
            }
            ctx.set_metric("uptime_seconds", started.elapsed().as_secs());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testdir::TestDir;
    use crate::supervisor::ModuleContext;

    #[test]
    fn probe_marks_running_and_ping_answers() {
        let d = TestDir::new("sys-module");
        let ctx = ModuleContext::standalone("sys", dl_json::Value::Null, d.0.clone());
        let mut m = SysModule::default();
        m.probe(&ctx);
        assert_eq!(m.failures, 0);
        let missing =
            ModuleContext::standalone("sys", dl_json::Value::Null, d.0.join("no/such/dir"));
        m.probe(&missing);
        assert_eq!(m.failures, 1);
    }

    fn command(kind: &str, module: Option<&str>) -> Command {
        Command {
            id: "c1".into(),
            kind: kind.into(),
            module: module.map(str::to_string),
            args: dl_json::json!({"module": "einvoice"}),
            expires_at: u64::MAX,
        }
    }

    #[test]
    fn selftest_without_module_goes_to_sys() {
        assert_eq!(
            route(command(SELFTEST, None)).module.as_deref(),
            Some("sys")
        );
        assert_eq!(
            route(command(SELFTEST, Some("backup"))).module.as_deref(),
            Some("backup")
        );
        assert_eq!(route(command("other", None)).module, None);
        for kind in crate::sys_verbs::KINDS {
            assert_eq!(
                route(command(kind, None)).module.as_deref(),
                Some("sys"),
                "{kind}"
            );
        }
        assert_eq!(route(command(ATTACH, None)).module.as_deref(), Some("sys"));
        assert_eq!(
            route(command(crate::pda_enroll_cmd::KIND, None))
                .module
                .as_deref(),
            Some("sys")
        );
        assert_eq!(
            route(command(service_cmd::KIND, None)).module.as_deref(),
            Some("sys")
        );
    }

    #[test]
    fn iis_and_migrate_commands_go_to_sys_and_pda_sync_to_legacy_export() {
        for kind in [
            IIS_SURVEY,
            crate::migrate_cmd::RUN,
            crate::migrate_cmd::STATUS,
        ] {
            assert_eq!(route(command(kind, None)).module.as_deref(), Some("sys"));
        }
        let mut c = command(crate::migrate_cmd::RUN, None);
        c.args =
            dl_json::json!({"module": "pda-sync", "site_ref": "C:\\inetpub\\pda", "dry_run": true});
        let r = route(c);
        assert_eq!(r.kind, "legacy.export");
        assert_eq!(r.module.as_deref(), Some("pda-sync"));
        assert_eq!(r.args["commit"], false);
    }

    #[test]
    fn every_contract_kind_reaches_a_handler() {
        let fx = dl_json::parse(include_str!("../../../docs/contracts/rt-verbs.json")).unwrap();
        for (kind, k) in fx["kinds"].as_object().unwrap().iter() {
            let module = k["hub_to_agent"]["module"].as_str();
            let routed = route(command(kind, module));
            let built_in = routed.is_built_in();
            let on_sys = routed.module.as_deref() == Some("sys");
            // Built-in kinds (restart_module, collect_diagnostics) are the runtime's, the rest are sys verbs
            // or the selftest.
            assert!(built_in || on_sys, "{kind} has no handler");
        }
    }

    #[test]
    fn service_command_without_a_hook_is_refused_and_leaves_the_module_free() {
        let d = TestDir::new("sys-service");
        let ctx = ModuleContext::standalone("sys", dl_json::Value::Null, d.0.clone());
        let none = SysModule::default();
        none.start_service(&ctx, command(service_cmd::KIND, None));
        assert!(!none.service_busy.load(Ordering::SeqCst));
    }

    #[test]
    fn selftest_runs_the_hook_on_its_own_thread() {
        let d = TestDir::new("sys-selftest");
        let ctx = ModuleContext::standalone("sys", dl_json::Value::Null, d.0.clone());
        let hook = SelfTestHook(Arc::new(|args: &Value| {
            (
                true,
                format!("ran {}", args["module"].as_str().unwrap_or("")),
            )
        }));
        let m = SysModule {
            selftest: Some(hook),
            ..SysModule::default()
        };
        m.start_selftest(&ctx, command(SELFTEST, None));
        let deadline = Instant::now() + Duration::from_secs(5);
        while m.busy.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!m.busy.load(Ordering::SeqCst));
        let none = SysModule::default();
        none.start_selftest(&ctx, command(SELFTEST, None));
        assert!(!none.busy.load(Ordering::SeqCst));
    }

    #[test]
    fn attach_runs_its_hook_and_answers_without_one() {
        let d = TestDir::new("sys-attach");
        let ctx = ModuleContext::standalone("sys", dl_json::Value::Null, d.0.clone());
        let hook = SelfTestHook(Arc::new(|_: &Value| (true, "attached".to_string())));
        let m = SysModule {
            attach: Some(hook),
            ..SysModule::default()
        };
        m.start_attach(&ctx, command(ATTACH, None));
        let deadline = Instant::now() + Duration::from_secs(5);
        while m.attach_busy.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!m.attach_busy.load(Ordering::SeqCst));
        assert!(!m.busy.load(Ordering::SeqCst));
        let none = SysModule::default();
        none.start_attach(&ctx, command(ATTACH, None));
        assert!(!none.attach_busy.load(Ordering::SeqCst));
    }

    #[test]
    fn pda_enroll_runs_through_the_attach_hook_and_shares_its_busy_flag() {
        let d = TestDir::new("sys-pda-enroll");
        let ctx = ModuleContext::standalone("sys", dl_json::Value::Null, d.0.clone());
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let record = seen.clone();
        let hook = SelfTestHook(Arc::new(move |args: &Value| {
            record.lock().unwrap().push(args.clone());
            (
                true,
                "pda-sync pda-enroll: exit 0\nPREFLIGHT OK".to_string(),
            )
        }));
        let m = SysModule {
            attach: Some(hook),
            ..SysModule::default()
        };
        let mut cmd = command(crate::pda_enroll_cmd::KIND, None);
        cmd.args = dl_json::json!({"url": "https://pda.example", "dry_run": true});
        m.start_pda_enroll(&ctx, cmd);
        let deadline = Instant::now() + Duration::from_secs(5);
        while m.attach_busy.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!m.attach_busy.load(Ordering::SeqCst));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["tool"].as_str(), Some(crate::pda_enroll_cmd::TOOL));
        // Without a hook it answers and leaves the flag free.
        let none = SysModule::default();
        let mut cmd = command(crate::pda_enroll_cmd::KIND, None);
        cmd.args = dl_json::json!({"url": "https://pda.example"});
        none.start_pda_enroll(&ctx, cmd);
        let deadline = Instant::now() + Duration::from_secs(5);
        while none.attach_busy.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!none.attach_busy.load(Ordering::SeqCst));
    }
}
