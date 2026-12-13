//! Payload supervisor: runs `payload.bin` as a child process, probes its health, restarts it
//! with back-off when it dies, and rolls back a new version that never becomes healthy.
//! Everything outside the loop (process spawn, probe, clock and sleep) is a port, so the
//! logic is tested with a fake process runner and a fake clock.

use crate::Error;
use crate::boot::BootMarker;
use crate::store::Store;

/// A running payload process.
pub trait Child {
    /// `Some(exit code)` once the process has ended.
    fn try_wait(&mut self) -> Result<Option<i32>, Error>;
    /// Kills the process.
    fn kill(&mut self) -> Result<(), Error>;
}

/// Starts the payload of a store version.
pub trait Runner {
    /// The process handle type.
    type C: Child;
    /// Spawns `versions/<version>/payload.bin run`.
    fn spawn(&mut self, version: &str) -> Result<Self::C, Error>;
}

/// Health probe of the running payload.
pub trait Probe {
    /// True when the payload of `version`, up for `uptime_ms`, is healthy.
    fn healthy(&mut self, version: &str, uptime_ms: u64) -> bool;
}

/// Clock and sleep, so tests need no real time.
pub trait Env {
    /// Monotonic milliseconds.
    fn now_ms(&self) -> u64;
    /// Sleeps up to `ms`; returns true when the service was asked to stop.
    fn wait(&mut self, ms: u64) -> bool;
}

/// What an update poll asks the supervisor to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Polled {
    /// Keep running.
    Nothing,
    /// This version is now `current` in the store: restart the payload on it.
    Switched(String),
    /// The launcher exe was replaced: exit so the service manager starts the new one.
    Restart,
}

/// Update port. The poll runs only while the running version is confirmed (so `previous`
/// is always a proven one) or while it is stuck crashing.
pub trait Updates<S: Store> {
    /// The running payload passed its first health probe.
    fn confirmed(&mut self) {}
    /// Checks for updates when due.
    fn poll(&mut self, _store: &mut S, _now_ms: u64) -> Polled {
        Polled::Nothing
    }
    /// `version` was rolled back and must not be installed again.
    fn rolled_back(&mut self, _version: &str) {}
}

/// No updates at all.
pub struct NoUpdates;

impl<S: Store> Updates<S> for NoUpdates {}

fn restart_for_launcher() -> Error {
    Error::Process("launcher updated; restart".into())
}

/// Timing knobs.
#[derive(Clone, Debug)]
pub struct Policy {
    /// Time between probes.
    pub probe_interval_ms: u64,
    /// Consecutive failed probes before the process is killed.
    pub unhealthy_after: u32,
    /// First restart delay; doubles per consecutive crash.
    pub backoff_start_ms: u64,
    /// Restart delay ceiling.
    pub backoff_max_ms: u64,
    /// A run at least this long resets the crash count and back-off.
    pub stable_after_ms: u64,
    /// Short runs of an unconfirmed version before it is rolled back.
    pub bad_after_crashes: u32,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            probe_interval_ms: 5_000,
            unhealthy_after: 3,
            backoff_start_ms: 1_000,
            backoff_max_ms: 60_000,
            stable_after_ms: 60_000,
            bad_after_crashes: 3,
        }
    }
}

/// What happened, for the service log and for tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Payload of this version started.
    Started(String),
    /// First healthy probe of a run.
    Confirmed(String),
    /// Process ended (exit code, or -1 when it could not start).
    Exited(String, i32),
    /// Killed after failed probes.
    ProbeKilled(String),
    /// Restart after this delay.
    Restarting(u64),
    /// An update made this version current; the payload restarts on it at once.
    Updated(String),
    /// Never-confirmed version replaced by the previous one.
    RolledBack {
        /// Bad version.
        from: String,
        /// Version running instead.
        to: String,
    },
}

/// Runs until the service is asked to stop. `Err` only when there is nothing to run.
pub fn run<S: Store, R: Runner, P: Probe, E: Env>(
    store: &mut S,
    marker: &BootMarker,
    runner: &mut R,
    probe: &mut P,
    env: &mut E,
    policy: &Policy,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    run_with_updates(
        store,
        marker,
        runner,
        probe,
        env,
        &mut NoUpdates,
        policy,
        events,
    )
}

/// [`run`] with an update port. An applied update restarts the payload on the new version,
/// which then has to earn confirmation or be rolled back like any unconfirmed one. `Err`
/// also when the launcher itself was replaced and must be restarted.
#[allow(clippy::too_many_arguments)]
pub fn run_with_updates<S: Store, R: Runner, P: Probe, E: Env, U: Updates<S>>(
    store: &mut S,
    marker: &BootMarker,
    runner: &mut R,
    probe: &mut P,
    env: &mut E,
    updates: &mut U,
    policy: &Policy,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let mut crashes: u32 = 0;
    let mut backoff = policy.backoff_start_ms;
    let mut begun: Option<String> = None;
    loop {
        let version = store
            .current()
            .ok_or_else(|| Error::Process("no payload installed".into()))?;
        if begun.as_deref() != Some(&version) {
            marker.begin(&version)?;
            begun = Some(version.clone());
        }
        let started = env.now_ms();
        let mut confirmed = false;
        let mut switched = false;
        match runner.spawn(&version) {
            Err(_) => events.push(Event::Exited(version.clone(), -1)),
            Ok(mut child) => {
                events.push(Event::Started(version.clone()));
                let mut bad_probes = 0u32;
                let code = loop {
                    if env.wait(policy.probe_interval_ms) {
                        child.kill()?;
                        return Ok(());
                    }
                    if let Some(code) = child.try_wait()? {
                        break code;
                    }
                    let up = env.now_ms().saturating_sub(started);
                    if probe.healthy(&version, up) {
                        bad_probes = 0;
                        if !confirmed {
                            confirmed = true;
                            marker.confirm()?;
                            events.push(Event::Confirmed(version.clone()));
                            updates.confirmed();
                        }
                    } else {
                        bad_probes += 1;
                        if bad_probes >= policy.unhealthy_after {
                            child.kill()?;
                            events.push(Event::ProbeKilled(version.clone()));
                            break -1;
                        }
                    }
                    if confirmed {
                        match updates.poll(store, env.now_ms()) {
                            Polled::Nothing => {}
                            Polled::Switched(new) => {
                                child.kill()?;
                                events.push(Event::Updated(new));
                                switched = true;
                                break 0;
                            }
                            Polled::Restart => {
                                child.kill()?;
                                return Err(restart_for_launcher());
                            }
                        }
                    }
                };
                events.push(Event::Exited(version.clone(), code));
            }
        }
        if switched {
            crashes = 0;
            backoff = policy.backoff_start_ms;
            continue;
        }
        let ran = env.now_ms().saturating_sub(started);
        if ran >= policy.stable_after_ms {
            crashes = 0;
            backoff = policy.backoff_start_ms;
        } else {
            crashes += 1;
        }
        if !confirmed && crashes >= policy.bad_after_crashes && store.previous().is_some() {
            store.rollback()?;
            marker.clear()?;
            begun = None;
            crashes = 0;
            backoff = policy.backoff_start_ms;
            updates.rolled_back(&version);
            events.push(Event::RolledBack {
                from: version,
                to: store.current().unwrap_or_default(),
            });
            continue;
        }
        // A payload that keeps crashing may only be fixable by an update.
        if crashes >= policy.bad_after_crashes {
            match updates.poll(store, env.now_ms()) {
                Polled::Nothing => {}
                Polled::Switched(new) => {
                    events.push(Event::Updated(new));
                    crashes = 0;
                    backoff = policy.backoff_start_ms;
                    continue;
                }
                Polled::Restart => return Err(restart_for_launcher()),
            }
        }
        events.push(Event::Restarting(backoff));
        if env.wait(backoff) {
            return Ok(());
        }
        backoff = (backoff * 2).min(policy.backoff_max_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    #[derive(Default)]
    struct Mem {
        cur: Option<String>,
        prev: Option<String>,
    }
    impl Store for Mem {
        fn current(&self) -> Option<String> {
            self.cur.clone()
        }
        fn previous(&self) -> Option<String> {
            self.prev.clone()
        }
        fn stage(&mut self, _: &str, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn flip(&mut self, v: &str) -> Result<(), Error> {
            self.prev = self.cur.replace(v.to_string());
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), Error> {
            self.cur = self.prev.take();
            Ok(())
        }
        fn prune(&mut self, _: &[String]) -> Result<(), Error> {
            Ok(())
        }
        fn versions(&self) -> Vec<String> {
            vec![]
        }
    }

    /// Fake clock shared by env and children; `stop_after` waits end the run.
    struct FakeEnv {
        clock: Rc<Cell<u64>>,
        waits: u32,
        stop_after: u32,
        slept: Vec<u64>,
    }
    impl Env for FakeEnv {
        fn now_ms(&self) -> u64 {
            self.clock.get()
        }
        fn wait(&mut self, ms: u64) -> bool {
            self.waits += 1;
            self.slept.push(ms);
            self.clock.set(self.clock.get() + ms);
            self.waits > self.stop_after
        }
    }

    struct FakeChild {
        clock: Rc<Cell<u64>>,
        born: u64,
        /// Exits with this code once this long has passed (None: never).
        dies: Option<(u64, i32)>,
        killed: Rc<Cell<u32>>,
    }
    impl Child for FakeChild {
        fn try_wait(&mut self) -> Result<Option<i32>, Error> {
            Ok(self
                .dies
                .filter(|(after, _)| self.clock.get() - self.born >= *after)
                .map(|(_, c)| c))
        }
        fn kill(&mut self) -> Result<(), Error> {
            self.killed.set(self.killed.get() + 1);
            Ok(())
        }
    }

    struct FakeRunner {
        clock: Rc<Cell<u64>>,
        script: VecDeque<Option<(u64, i32)>>,
        spawned: Vec<String>,
        killed: Rc<Cell<u32>>,
    }
    impl Runner for FakeRunner {
        type C = FakeChild;
        fn spawn(&mut self, version: &str) -> Result<FakeChild, Error> {
            self.spawned.push(version.to_string());
            Ok(FakeChild {
                clock: self.clock.clone(),
                born: self.clock.get(),
                dies: self.script.pop_front().unwrap_or(None),
                killed: self.killed.clone(),
            })
        }
    }

    struct Probe1(bool);
    impl Probe for Probe1 {
        fn healthy(&mut self, _: &str, _: u64) -> bool {
            self.0
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dl-sup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    struct Rig {
        store: Mem,
        runner: FakeRunner,
        env: FakeEnv,
        marker: BootMarker,
        events: Vec<Event>,
    }
    fn rig(
        name: &str,
        cur: &str,
        prev: Option<&str>,
        script: Vec<Option<(u64, i32)>>,
        stop_after: u32,
    ) -> Rig {
        let clock = Rc::new(Cell::new(0));
        Rig {
            store: Mem {
                cur: Some(cur.into()),
                prev: prev.map(Into::into),
            },
            runner: FakeRunner {
                clock: clock.clone(),
                script: script.into(),
                spawned: vec![],
                killed: Rc::new(Cell::new(0)),
            },
            env: FakeEnv {
                clock,
                waits: 0,
                stop_after,
                slept: vec![],
            },
            marker: BootMarker::new(&tmp(name)),
            events: vec![],
        }
    }
    fn go(r: &mut Rig, healthy: bool) -> Result<(), Error> {
        run(
            &mut r.store,
            &r.marker,
            &mut r.runner,
            &mut Probe1(healthy),
            &mut r.env,
            &Policy::default(),
            &mut r.events,
        )
    }

    #[test]
    fn healthy_payload_is_confirmed_and_stop_kills_it() {
        let mut r = rig("ok", "2.0.0", None, vec![None], 2);
        go(&mut r, true).unwrap();
        assert_eq!(
            r.events,
            vec![
                Event::Started("2.0.0".into()),
                Event::Confirmed("2.0.0".into())
            ]
        );
        assert!(r.marker.read().unwrap().confirmed);
        assert_eq!(r.runner.killed.get(), 1);
    }

    #[test]
    fn failed_probes_kill_and_restart_with_backoff() {
        let mut r = rig("probe", "2.0.0", None, vec![None, None], 5);
        go(&mut r, false).unwrap();
        assert!(r.events.contains(&Event::ProbeKilled("2.0.0".into())));
        assert!(r.events.contains(&Event::Restarting(1_000)));
        assert_eq!(r.runner.spawned.len(), 2);
    }

    #[test]
    fn crash_backoff_doubles_and_caps() {
        let script = vec![Some((0, 1)); 10];
        let mut r = rig("backoff", "2.0.0", None, script, 40);
        go(&mut r, true).unwrap();
        let delays: Vec<u64> = r
            .events
            .iter()
            .filter_map(|e| {
                if let Event::Restarting(d) = e {
                    Some(*d)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(&delays[..4], &[1_000, 2_000, 4_000, 8_000]);
        assert!(delays.iter().all(|d| *d <= 60_000));
    }

    #[test]
    fn unconfirmed_new_version_that_keeps_crashing_rolls_back() {
        let script = vec![Some((10, 1)), Some((10, 1)), Some((10, 1)), None];
        let mut r = rig("rollback", "2.0.1", Some("2.0.0"), script, 12);
        go(&mut r, true).unwrap();
        assert!(r.events.contains(&Event::RolledBack {
            from: "2.0.1".into(),
            to: "2.0.0".into()
        }));
        assert_eq!(r.runner.spawned.last().unwrap(), "2.0.0");
        assert_eq!(r.store.current().as_deref(), Some("2.0.0"));
    }

    #[test]
    fn confirmed_version_that_crashes_later_is_not_rolled_back() {
        // Healthy for a while (confirmed), then crashes repeatedly: restart, never roll back.
        let script = vec![Some((20_000, 1)); 5];
        let mut r = rig("late", "2.0.1", Some("2.0.0"), script, 30);
        go(&mut r, true).unwrap();
        assert!(
            !r.events
                .iter()
                .any(|e| matches!(e, Event::RolledBack { .. }))
        );
        assert_eq!(r.store.current().as_deref(), Some("2.0.1"));
    }

    #[test]
    fn nothing_installed_is_an_error() {
        let mut r = rig("none", "x", None, vec![], 1);
        r.store.cur = None;
        assert!(matches!(go(&mut r, true), Err(Error::Process(_))));
    }
}
