//! The SMILE diagnosis (`MM.Membership.Agent --check-smile --diagnose`): the checks the hub
//! asks for with the heartbeat answer header and the `check-smile` command prints.

use crate::identity::Tracker;
use crate::smile::SmileHealth;
use crate::stj::J;

/// One check of a diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What was checked.
    pub name: &'static str,
    /// Whether it passed.
    pub ok: bool,
    /// A short, secret-free note (the error text when it failed).
    pub detail: String,
}

/// The result of one diagnosis run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    /// Whether every check passed.
    pub smile_ok: bool,
    /// The checks, in run order.
    pub checks: Vec<Check>,
}

impl Diagnosis {
    /// The heartbeat's `Diagnostics` value.
    pub fn to_j(&self) -> J {
        J::Obj(vec![
            ("SmileOk", J::Bool(self.smile_ok)),
            (
                "Checks",
                J::Arr(
                    self.checks
                        .iter()
                        .map(|c| {
                            J::Obj(vec![
                                ("Name", J::str(c.name)),
                                ("Ok", J::Bool(c.ok)),
                                ("Detail", J::str(&c.detail)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    /// One line per check, for the console.
    pub fn lines(&self) -> Vec<String> {
        self.checks
            .iter()
            .map(|c| {
                format!(
                    "{} {}{}",
                    if c.ok { "ok  " } else { "FAIL" },
                    c.name,
                    if c.detail.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", c.detail)
                    }
                )
            })
            .collect()
    }
}

/// Runs the checks: the SMILE connection and the pinned database identity reading.
pub fn run(smile: &dyn SmileHealth, tracker: &Tracker) -> Diagnosis {
    let mut checks = Vec::new();
    let ping = smile.ping();
    checks.push(Check {
        name: "smile_connection",
        ok: ping.is_ok(),
        detail: ping.err().map(|e| e.to_string()).unwrap_or_default(),
    });
    let identity = tracker.current().is_some();
    checks.push(Check {
        name: "database_identity",
        ok: identity,
        detail: if identity {
            String::new()
        } else {
            "no identity reading yet".to_owned()
        },
    });
    Diagnosis {
        smile_ok: checks.iter().all(|c| c.ok),
        checks,
    }
}
