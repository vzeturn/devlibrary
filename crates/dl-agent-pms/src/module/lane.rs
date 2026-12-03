//! One running binding inside the module: its stop signal, status, metrics and command inbox,
//! so every cloud has its own state and none can mark another one up or down.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dl_agent::command::Command;
use dl_agent::supervisor::ModuleContext;
use dl_json::Map;

use super::settings::Settings;
use crate::ctx::Ctx;

/// What a lane reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneState {
    /// Started, nothing known yet.
    Starting,
    /// Connected.
    Running,
    /// Waiting, reconnecting or parked.
    Degraded,
}

#[derive(Default)]
struct Shared {
    state: Mutex<(Option<LaneState>, String, Map)>,
    inbox: Mutex<VecDeque<Command>>,
    peers: Mutex<Vec<(String, String)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A binding's view of the module.
#[derive(Clone)]
pub struct Lane {
    /// The binding name.
    pub name: String,
    /// The module context (answers commands, reports, shared SQL pools).
    pub module: ModuleContext,
    /// Where this binding's config and state are.
    pub settings: Settings,
    /// Cancelled when the binding stops.
    pub stop: Ctx,
    shared: Arc<Shared>,
}

impl Lane {
    /// A new lane.
    pub fn new(name: &str, module: ModuleContext, settings: Settings) -> Lane {
        Lane {
            name: name.to_owned(),
            module,
            settings,
            stop: Ctx::background(),
            shared: Arc::default(),
        }
    }

    /// Connected.
    pub fn set_running(&self, detail: &str) {
        let mut s = lock(&self.shared.state);
        s.0 = Some(LaneState::Running);
        s.1 = detail.to_owned();
    }

    /// Working with problems.
    pub fn set_degraded(&self, detail: &str) {
        let mut s = lock(&self.shared.state);
        s.0 = Some(LaneState::Degraded);
        s.1 = detail.to_owned();
    }

    /// Replaces the metrics.
    pub fn set_metrics(&self, m: Map) {
        lock(&self.shared.state).2 = m;
    }

    /// The state, detail and metrics now.
    pub fn snapshot(&self) -> (LaneState, String, Map) {
        let s = lock(&self.shared.state);
        (s.0.unwrap_or(LaneState::Starting), s.1.clone(), s.2.clone())
    }

    /// Queues a command for this lane.
    pub fn push_command(&self, c: Command) {
        lock(&self.shared.inbox).push_back(c);
    }

    /// The next queued command.
    pub fn next_command(&self) -> Option<Command> {
        lock(&self.shared.inbox).pop_front()
    }

    /// Sleeps up to `d`; true when the lane was stopped meanwhile.
    pub fn stopped_within(&self, d: Duration) -> bool {
        !self.stop.sleep(d)
    }

    /// Name and detail of every binding (for `pms.status`).
    pub fn set_peers(&self, p: Vec<(String, String)>) {
        *lock(&self.shared.peers) = p;
    }

    /// Name and detail of every binding.
    pub fn peers(&self) -> Vec<(String, String)> {
        lock(&self.shared.peers).clone()
    }
}
