//! Port of the pure functions of `src/domain/lanes.ts` used per heartbeat.

use crate::js::is_js_ws;
use crate::js::parse_int_or_zero;
use dl_hash::{Digest, Sha256};

/// The semver step from the current stable to a promoted release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bump {
    /// Major differs.
    Major,
    /// Minor differs.
    Minor,
    /// Anything else.
    Patch,
    /// No stable yet.
    Initial,
}

/// From `after_hours` after promotion, `percent` of stable agents are offered a minor release.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RampStep {
    /// Hours after promotion.
    pub after_hours: f64,
    /// Share of agents, 0 to 100.
    pub percent: f64,
}

/// The ramp used when the configured one is missing or invalid.
pub const DEFAULT_RAMP: [RampStep; 3] = [
    RampStep {
        after_hours: 0.0,
        percent: 10.0,
    },
    RampStep {
        after_hours: 24.0,
        percent: 50.0,
    },
    RampStep {
        after_hours: 48.0,
        percent: 100.0,
    },
];

fn core(version: &str) -> Vec<f64> {
    version
        .split('-')
        .next()
        .unwrap_or("")
        .split('.')
        .map(parse_int_or_zero)
        .collect()
}

/// `bumpOf`: the step from `current_stable` (None = no stable) to `next`.
pub fn bump_of(current_stable: Option<&str>, next: &str) -> Bump {
    let Some(cur) = current_stable else {
        return Bump::Initial;
    };
    let (a, b) = (core(cur), core(next));
    let at = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
    if at(&a, 0) != at(&b, 0) {
        Bump::Major
    } else if at(&a, 1) != at(&b, 1) {
        Bump::Minor
    } else {
        Bump::Patch
    }
}

/// One `^\s*(\d{1,max}):(\d{1,3})\s*$` field: ASCII digits only, JS whitespace around.
fn digits(s: &str, max: usize) -> Option<f64> {
    if s.is_empty() || s.len() > max || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `parseRamp`: "hours:percent,..." with rising hours, non-falling percents, ending at 100; else the default.
pub fn parse_ramp(text: &str) -> Vec<RampStep> {
    let default = || DEFAULT_RAMP.to_vec();
    if text.trim_matches(is_js_ws).is_empty() {
        return default();
    }
    let mut steps: Vec<RampStep> = Vec::new();
    for part in text.split(',') {
        let Some((h, p)) = part.trim_matches(is_js_ws).split_once(':') else {
            return default();
        };
        let (Some(after_hours), Some(percent)) = (digits(h, 4), digits(p, 3)) else {
            return default();
        };
        if percent > 100.0 {
            return default();
        }
        if let Some(prev) = steps.last()
            && (after_hours <= prev.after_hours || percent < prev.percent)
        {
            return default();
        }
        steps.push(RampStep {
            after_hours,
            percent,
        });
    }
    if steps.last().map(|s| s.percent) == Some(100.0) {
        steps
    } else {
        default()
    }
}

/// `rampPercent`: the ramp's percent `elapsed_seconds` after promotion (0 before its first step).
pub fn ramp_percent(steps: &[RampStep], elapsed_seconds: f64) -> f64 {
    let mut pct = 0.0;
    for s in steps {
        if elapsed_seconds >= s.after_hours * 3600.0 {
            pct = s.percent;
        }
    }
    pct
}

/// JS `Math.min` (NaN wins), unlike `f64::min`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// `offeredPercent`: None for a major (only opted-in tenants and sites get it).
pub fn offered_percent(
    bump: Bump,
    ramp: &[RampStep],
    elapsed_seconds: f64,
    ceiling: f64,
) -> Option<f64> {
    let lane = match bump {
        Bump::Major => return None,
        Bump::Minor => ramp_percent(ramp, elapsed_seconds),
        Bump::Patch | Bump::Initial => 100.0,
    };
    Some(js_min(lane, ceiling))
}

/// `rolloutBucket`: `sha256(agent_id|product|version)[0..2]` big-endian, mod 100 (same as dl-agent).
pub fn rollout_bucket(agent_id: &str, product: &str, version: &str) -> u32 {
    let h = Sha256::digest(format!("{agent_id}|{product}|{version}"));
    ((u32::from(h[0]) << 8) | u32::from(h[1])) % 100
}

/// `rollout_bucket` over already joined `agent|product|version` text.
pub fn rollout_bucket_joined(joined: &str) -> u32 {
    let h = Sha256::digest(joined);
    ((u32::from(h[0]) << 8) | u32::from(h[1])) % 100
}

/// `in_rollout` over already joined text.
pub fn in_rollout_joined(joined: &str, percent: f64) -> bool {
    f64::from(rollout_bucket_joined(joined)) < js_min(percent, 100.0)
}

/// `inRollout`: the agent's bucket is below `min(percent, 100)`.
pub fn in_rollout(agent_id: &str, product: &str, version: &str, percent: f64) -> bool {
    f64::from(rollout_bucket(agent_id, product, version)) < js_min(percent, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f64 = 3600.0;

    #[test]
    fn bump_cases() {
        assert_eq!(bump_of(None, "1.0.0"), Bump::Initial);
        assert_eq!(bump_of(Some("1.3.6"), "1.3.7"), Bump::Patch);
        assert_eq!(bump_of(Some("1.3.6"), "1.3.7-rc.1"), Bump::Patch);
        assert_eq!(bump_of(Some("1.3.6"), "1.4.0"), Bump::Minor);
        assert_eq!(bump_of(Some("1.3.6"), "2.0.0"), Bump::Major);
    }

    #[test]
    fn ramp_parse_and_fallback() {
        assert_eq!(parse_ramp("0:10,24:50,48:100").len(), 3);
        assert_eq!(
            parse_ramp(" 0:20 , 12:100 ")[1],
            RampStep {
                after_hours: 12.0,
                percent: 100.0
            }
        );
        for bad in [
            "",
            "  ",
            "0:10",
            "0:10,0:100",
            "0:50,24:40,48:100",
            "0:101",
            "a:b",
            "0:10,24:100,",
            "12345:100",
            "0:1000",
        ] {
            assert_eq!(parse_ramp(bad), DEFAULT_RAMP.to_vec(), "{bad:?}");
        }
    }

    #[test]
    fn offered() {
        let r = DEFAULT_RAMP;
        assert_eq!(offered_percent(Bump::Patch, &r, 0.0, 100.0), Some(100.0));
        assert_eq!(
            offered_percent(Bump::Minor, &r, 30.0 * H, 100.0),
            Some(50.0)
        );
        assert_eq!(offered_percent(Bump::Minor, &r, 72.0 * H, 30.0), Some(30.0));
        assert_eq!(offered_percent(Bump::Major, &r, 72.0 * H, 100.0), None);
        assert_eq!(ramp_percent(&r, -1.0), 0.0);
    }

    #[test]
    fn bucket_matches_the_ts_and_the_agent() {
        assert_eq!(rollout_bucket("agent-1", "dl-agent", "1.4.0"), 14);
        assert!(in_rollout("agent-1", "dl-agent", "1.4.0", 15.0));
        assert!(!in_rollout("agent-1", "dl-agent", "1.4.0", 14.0));
        assert!(!in_rollout("agent-1", "dl-agent", "1.4.0", f64::NAN));
        assert!(in_rollout("agent-1", "dl-agent", "1.4.0", 1e9));
    }
}
