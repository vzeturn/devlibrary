//! When an update may restart the agent: only while the modules are idle (RT-1750).
//!
//! Installing an update stops every module and restarts the process. A PMS request cut by
//! that restart fails at the hotel (a Check-In bill that cannot be signed), so an update
//! waits until no module has work in flight and none has finished work for
//! [`Timing::idle_seconds`]. A machine that never goes quiet must still get its updates, so
//! after [`Timing::max_wait_seconds`] of waiting the update goes ahead anyway (the drain
//! before the swap still lets in-flight work finish).
//!
//! The hub config's `update` section tunes it:
//! `{"update": {"idle_seconds": 30, "max_idle_wait_seconds": 1800}}`.

use dl_json::Value;

use crate::Error;

/// Quiet time before an update may restart the agent, by default (seconds).
pub const IDLE_SECONDS: u64 = 30;
/// Longest an update waits for the modules to go idle, by default (seconds).
pub const MAX_IDLE_WAIT_SECONDS: u64 = 1800;
/// Highest value either setting accepts (a day).
const MAX_SETTING: u64 = 86_400;

/// What the modules are doing ([`crate::supervisor::Supervisor::activity`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Units of work (PMS requests) running now, over every module.
    pub in_flight: u64,
    /// Unix seconds the last unit of work started or finished (0: none yet).
    pub last_work_at: u64,
}

/// How long an update waits for quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// Seconds without work before the restart may happen.
    pub idle_seconds: u64,
    /// Seconds an update waits for quiet before it goes ahead anyway.
    pub max_wait_seconds: u64,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            idle_seconds: IDLE_SECONDS,
            max_wait_seconds: MAX_IDLE_WAIT_SECONDS,
        }
    }
}

/// The idle check's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Idle: install now.
    Go,
    /// Busy: wait, with the reason.
    Wait(String),
    /// Busy, but the update has waited long enough: install now and say why.
    GiveUp(String),
}

impl Timing {
    /// The timing in a config body; a bad value keeps its default and returns the error so
    /// it can be reported.
    pub fn from_config(body: &Value) -> (Timing, Option<Error>) {
        let mut t = Timing::default();
        let Some(u) = body.get("update").filter(|u| u.is_object()) else {
            return (t, None);
        };
        let mut bad = None;
        for (key, slot) in [
            ("idle_seconds", &mut t.idle_seconds),
            ("max_idle_wait_seconds", &mut t.max_wait_seconds),
        ] {
            match u.get(key) {
                None | Some(Value::Null) => {}
                Some(v) => match v.as_u64().filter(|n| *n <= MAX_SETTING) {
                    Some(n) => *slot = n,
                    None => {
                        bad = Some(Error::Config(format!(
                            "update.{key} must be 0..={MAX_SETTING} seconds"
                        )));
                    }
                },
            }
        }
        (t, bad)
    }

    /// Whether an update may restart the agent at `now` given the modules' `activity`;
    /// `waiting_since` is when this update first had to wait for quiet (`None`: not yet).
    pub fn gate(&self, activity: Activity, now: u64, waiting_since: Option<u64>) -> Gate {
        let quiet_for = now.saturating_sub(activity.last_work_at);
        let busy = if activity.in_flight > 0 {
            Some(format!("{} PMS request(s) in flight", activity.in_flight))
        } else if activity.last_work_at > 0 && quiet_for < self.idle_seconds {
            Some(format!(
                "last PMS request {quiet_for} s ago, waiting for {} s of quiet",
                self.idle_seconds
            ))
        } else {
            None
        };
        let Some(why) = busy else {
            return Gate::Go;
        };
        let waited = waiting_since.map_or(0, |since| now.saturating_sub(since));
        if waited >= self.max_wait_seconds {
            Gate::GiveUp(format!(
                "{why}; waited {waited} s for quiet, installing anyway"
            ))
        } else {
            Gate::Wait(why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dl_json::json;

    fn busy(in_flight: u64, last_work_at: u64) -> Activity {
        Activity {
            in_flight,
            last_work_at,
        }
    }

    #[test]
    fn idle_modules_let_the_update_go() {
        let t = Timing::default();
        assert_eq!(
            t.gate(Activity::default(), 5, None),
            Gate::Go,
            "no work ever"
        );
        assert_eq!(
            t.gate(busy(0, 1_000), 1_030, None),
            Gate::Go,
            "30 s of quiet"
        );
    }

    #[test]
    fn work_in_flight_or_just_finished_holds_it() {
        let t = Timing::default();
        let Gate::Wait(why) = t.gate(busy(2, 1_000), 1_000, None) else {
            panic!("in flight must wait");
        };
        assert!(why.contains("2 PMS request(s) in flight"), "{why}");
        let Gate::Wait(why) = t.gate(busy(0, 1_000), 1_010, Some(1_005)) else {
            panic!("10 s of quiet must wait");
        };
        assert!(why.contains("10 s ago"), "{why}");
    }

    #[test]
    fn a_machine_that_never_goes_quiet_still_updates_after_the_cap() {
        let t = Timing::default();
        assert!(matches!(
            t.gate(busy(1, 2_000), 2_000, Some(2_000 - 1_799)),
            Gate::Wait(_)
        ));
        let Gate::GiveUp(why) = t.gate(busy(1, 2_000), 2_000, Some(2_000 - 1_800)) else {
            panic!("the cap must let it go");
        };
        assert!(why.contains("installing anyway"), "{why}");
    }

    #[test]
    fn settings_come_from_the_update_section_and_bad_ones_keep_the_default() {
        let (t, err) = Timing::from_config(&json!({}));
        assert!(err.is_none());
        assert_eq!(t, Timing::default());
        let (t, err) = Timing::from_config(
            &json!({"update": {"idle_seconds": 5, "max_idle_wait_seconds": 60}}),
        );
        assert!(err.is_none());
        assert_eq!(
            t,
            Timing {
                idle_seconds: 5,
                max_wait_seconds: 60
            }
        );
        let (t, err) = Timing::from_config(&json!({"update": {"idle_seconds": "x"}}));
        assert!(err.is_some());
        assert_eq!(t, Timing::default());
        let (t, err) = Timing::from_config(&json!({"update": {"idle_seconds": 0}}));
        assert!(err.is_none());
        assert_eq!(
            t.gate(busy(0, 100), 100, None),
            Gate::Go,
            "0 disables the quiet wait"
        );
    }
}
