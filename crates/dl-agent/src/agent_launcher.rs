//! RT-3936 S2/S3: the payload keeps `<data>/launcher.json` equal to the hub's `launcher` config
//! section, restarts the launcher service once per change (the launcher reads the file only at
//! its start), reports `launcher_cfg` and answers `apply_config` and `launcher_state`. The section is
//! not a module section, so a change of it never restarts a module.

use dl_json::{Value, json};

use super::Agent;
use crate::command::Command;
use crate::launcher_env::{self, Desired, Reconciled, Restart};

type Env = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// How the agent sees its launcher: the environment the launcher gave this process and, in
/// tests, the launcher restarts that would have run.
pub(super) struct LauncherHook {
    env: Env,
    #[cfg(test)]
    pub(super) restarts: u32,
    /// Tests: the restart fails, as a service that will not stop.
    #[cfg(test)]
    pub(super) fail_restart: bool,
}

impl Default for LauncherHook {
    fn default() -> LauncherHook {
        LauncherHook::new(Box::new(|k| std::env::var(k).ok()))
    }
}

impl LauncherHook {
    pub(super) fn new(env: Env) -> LauncherHook {
        LauncherHook {
            env,
            #[cfg(test)]
            restarts: 0,
            #[cfg(test)]
            fail_restart: false,
        }
    }
}

impl Agent {
    /// The launcher's environment variable `k`.
    pub(super) fn launcher_var(&self, k: &str) -> Option<String> {
        (self.launcher.env)(k)
    }

    /// Whether a 2.x launcher started this process (a 1.x service or a bare payload has none).
    fn under_launcher(&self) -> bool {
        self.launcher_var(launcher_env::LAUNCHER_VERSION_VAR)
            .is_some()
    }

    fn desired_launcher(&self) -> Option<Desired> {
        let c = &self.config.current;
        Desired::from_body(&c.body, &self.channel, c.version)
    }

    /// The heartbeat's `launcher_cfg`: the file read back, and `state` `ok` (as the hub wants),
    /// `restart_capped` (written, the launcher restart waits on the hourly cap), `drift` (not
    /// yet written), `unmanaged` (the hub has no section), `error` or `no_launcher`.
    pub(super) fn launcher_cfg(&self) -> Value {
        if !self.under_launcher() {
            return launcher_env::no_launcher_json();
        }
        let dir = &self.opts.data_dir;
        let file = launcher_env::read_state(dir);
        let state = match (&file.error, self.desired_launcher()) {
            (Some(_), _) => "error",
            (None, None) => "unmanaged",
            (None, Some(want)) => {
                if file.digest.as_deref() != Some(&launcher_env::digest(want.render().as_bytes())) {
                    "drift"
                } else if launcher_env::restart_pending(dir) {
                    "restart_capped"
                } else {
                    "ok"
                }
            }
        };
        file.to_json(state)
    }

    /// Reconciles the file with the hub's section; without a section (an older hub) only the
    /// channel follows the hub (RT-3075). Returns what changed and whether the launcher
    /// restarts now.
    fn reconcile_launcher(&mut self, now: u64) -> Result<(Option<Reconciled>, Restart), String> {
        let dir = self.opts.data_dir.clone();
        let Some(want) = self.desired_launcher() else {
            match launcher_env::sync_channel(&dir, &self.channel, |k| self.launcher_var(k)) {
                Ok(true) => {
                    dl_log::info!("launcher.json channel follows the hub"; channel = %self.channel)
                }
                Ok(false) => {}
                Err(e) => return Err(format!("cannot update launcher.json channel: {e}")),
            }
            return Ok((None, Restart::Idle));
        };
        let r = launcher_env::reconcile(&dir, &want)?;
        if r.written {
            dl_log::info!("launcher.json follows the hub config";
                version = want.hub_config_version, digest = %r.after_digest, restart = r.needs_restart);
        }
        let needed = r.needs_restart.then_some(r.after_digest.as_str());
        let restart = launcher_env::plan_restart(&dir, needed, now)?;
        if restart == Restart::Capped {
            dl_log::warn!("launcher restart waits: hourly cap reached"; digest = %r.after_digest);
        }
        Ok((Some(r), restart))
    }

    /// Once a beat, after the results went out: reconcile, then restart the launcher when the
    /// guard says so.
    pub(super) fn beat_launcher(&mut self, now: u64) {
        if !self.under_launcher() {
            return;
        }
        match self.reconcile_launcher(now) {
            Ok((_, Restart::Go)) => self.restart_launcher(),
            Ok(_) => {}
            Err(e) => dl_log::warn!("cannot reconcile launcher.json"; error = %e),
        }
    }

    /// Restarts the launcher service so that it reads the new file. Under test it only counts.
    fn restart_launcher(&mut self) {
        #[cfg(test)]
        {
            self.launcher.restarts += 1;
            if self.launcher.fail_restart {
                self.restart_launcher_failed();
            }
        }
        #[cfg(not(test))]
        if !self.stop_launcher_service() {
            self.restart_launcher_failed();
        }
    }

    /// The restart did not happen: its digest is not spent, the next beat tries again.
    fn restart_launcher_failed(&self) {
        if let Err(e) = launcher_env::restart_failed(&self.opts.data_dir) {
            dl_log::warn!("cannot keep the failed launcher restart pending"; error = %e);
        }
    }

    /// `apply_config` and `launcher_state`.
    pub(super) fn launcher_command(&mut self, cmd: &Command, now: u64) {
        if cmd.kind == "launcher_state" {
            let out = self.launcher_state_json();
            self.answer(&cmd.id, true, dl_json::to_string(&out));
            return;
        }
        let version = self.config.current.version;
        if !self.under_launcher() {
            let out = json!({"before_digest": null, "after_digest": null, "restarted": false,
                "config_version": version, "state": "no_launcher"});
            self.answer(&cmd.id, true, dl_json::to_string(&out));
            return;
        }
        match self.reconcile_launcher(now) {
            Ok((r, restart)) => {
                let current = launcher_env::read_state(&self.opts.data_dir).digest;
                let (before, after, written) = match r {
                    Some(r) => (r.before_digest, Some(r.after_digest), r.written),
                    None => (current.clone(), current, false),
                };
                let state = self
                    .launcher_cfg()
                    .get("state")
                    .cloned()
                    .unwrap_or(Value::Null);
                let out = json!({"before_digest": before, "after_digest": after, "written": written,
                    "restarted": restart == Restart::Go, "restart_capped": restart == Restart::Capped,
                    "config_version": version, "state": state});
                self.answer(&cmd.id, true, dl_json::to_string(&out));
                if restart == Restart::Go {
                    // The stop ends this process: the answer goes out first.
                    self.flush_results();
                    self.restart_launcher();
                }
            }
            Err(e) => {
                let out = json!({"error": e, "config_version": version, "restarted": false});
                self.answer(&cmd.id, false, dl_json::to_string(&out));
            }
        }
    }

    fn launcher_state_json(&self) -> Value {
        let modules: Vec<Value> = self
            .supervisor
            .statuses()
            .iter()
            .map(|s| s.to_json())
            .collect();
        let mut out = json!({
            "launcher_cfg": self.launcher_cfg(), "version": self.opts.version.to_string(),
            "channel": self.channel, "config_version": self.config.current.version,
            "update": {"state": self.update_status.0, "version": self.update_status.1},
            "modules": modules,
        });
        if let Some(map) = out.as_object_mut() {
            for (k, v) in launcher_env::heartbeat_fields(|k| self.launcher_var(k)) {
                map.insert(k, v);
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "agent_launcher_tests.rs"]
mod tests;
