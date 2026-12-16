//! Port of the pure functions of `src/domain/lanes.ts` used per heartbeat.

use crate::js::is_js_ws;
use crate::js::parse_int_or_zero;
use crate::call::num;
use crate::json::{self, Json};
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

/// `inRollout`: the agent's bucket is below `min(percent, 100)`.
pub fn in_rollout(agent_id: &str, product: &str, version: &str, percent: f64) -> bool {
    f64::from(rollout_bucket(agent_id, product, version)) < js_min(percent, 100.0)
}

// ---- RT-3590 slice 8: the decision glue of `src/services/lanes.ts` (the Worker keeps the D1/KV reads) ----

/// Marks the pause an auto-rollback sets (`AUTO_ROLLBACK_PREFIX`).
const AUTO_ROLLBACK_PREFIX: &str = "auto-rollback: ";

/// `manifestCeiling`: the signed manifest's `rollout_percent` and how it read (0 ok, 1 unreadable, 2 invalid);
/// the host logs a non-zero state. Either fault offers the release in full and leaves the cut to the agent.
fn manifest_ceiling(manifest: &str) -> (f64, u8) {
    match json::parse(manifest) {
        // JSON.parse threw, or `null.rollout_percent` did: both land in the TS catch.
        None | Some(Json::Null) => (100.0, 1),
        Some(Json::Obj(kv)) => match kv.iter().rev().find(|(k, _)| k == "rollout_percent") {
            Some((_, Json::Num(n))) if (0.0..=100.0).contains(n) => (*n, 0),
            _ => (100.0, 2),
        },
        Some(_) => (100.0, 2),
    }
}

/// `stableOffered`. Fields: agent id, product, version, has promotion, bump ("" = none recorded), promoted_at, now,
/// allowed, site gate ("hold" | "offer" | other), MINOR_RAMP text, stored manifest. Answers `offered` then the ceiling state.
pub(crate) fn offer(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    let (agent, product, version) = (g(0), g(1), g(2));
    let promoted = g(3) == "1";
    let bump = if g(4).is_empty() { Bump::Patch } else { crate::call::bump_from(g(4)) };
    let (ceiling, state) = manifest_ceiling(g(10));
    let now = num(g(6));
    let offered = if bump == Bump::Major {
        g(7) == "1" && in_rollout(agent, product, version, ceiling)
    } else if promoted && g(8) == "hold" {
        false
    } else if promoted && g(8) == "offer" {
        in_rollout(agent, product, version, ceiling)
    } else {
        let elapsed = now - if promoted { num(g(5)) } else { now };
        let pct = offered_percent(bump, &parse_ramp(g(9)), elapsed, ceiling).unwrap_or(0.0);
        in_rollout(agent, product, version, pct)
    };
    format!("{}{state}", u8::from(offered))
}

/// `releaseLane`'s rollout. Fields: bump, promoted_at, now, has promotion and stable release (1/0), MINOR_RAMP text,
/// stable manifest. Answers `state:percent` (percent empty for a major or before promotion).
pub(crate) fn rollout(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    if g(3) != "1" {
        return "0:".into();
    }
    let (ceiling, state) = manifest_ceiling(g(5));
    let elapsed = num(g(2)) - num(g(1));
    let pct = offered_percent(crate::call::bump_from(g(0)), &parse_ramp(g(4)), elapsed, ceiling);
    format!("{state}:{}", pct.map_or(String::new(), crate::call::fmt))
}

/// `selftestFails`: the `fail` count of a stored summary, or the kind of fault (s syntax, t null, n no count).
fn selftest_fails(summary: &str) -> Result<f64, char> {
    match json::parse(summary).ok_or('s')? {
        Json::Null => Err('t'),
        Json::Obj(kv) => match kv.iter().rev().find(|(k, _)| k == "fail") {
            Some((_, Json::Num(n))) => Ok(*n),
            _ => Err('n'),
        },
        _ => Err('n'),
    }
}

/// `watchCanary`'s decision. Fields: now, window hours, max missed beats, max errors/h, has previous, previous,
/// has pause reason, pause reason, agent count, then per agent: id, installed_at, last heartbeat, heartbeat seconds,
/// rolled back, has selftest, selftest summary text, error count. Answers `S` + the verdict (an operator-less
/// auto-rollback pause is sticky), `R` + the evaluation, or `E<kind><agent index>` for a summary without a fail count.
pub(crate) fn watch(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    let has_prev = g(4) == "1";
    if g(6) == "1" && g(7).starts_with(AUTO_ROLLBACK_PREFIX) {
        let parts = ["rollback".to_string(), u8::from(has_prev).to_string(), if has_prev { g(5).into() } else { String::new() }, g(7)[AUTO_ROLLBACK_PREFIX.len()..].to_string()];
        return format!("S{}", crate::health::pack(&parts));
    }
    let n: usize = g(8).parse().unwrap_or(0).min(a.len());
    let mut c: Vec<String> = (0..6).map(|i| g(i).to_string()).collect();
    c.push(n.to_string());
    for i in 0..n {
        let b = 9 + 8 * i;
        let (selftest, fail) = if g(b + 5) == "1" {
            match selftest_fails(g(b + 6)) {
                Ok(f) => ("1", crate::js::js_num_str(f)),
                Err(kind) => return format!("E{kind}{i}"),
            }
        } else {
            ("0", String::new())
        };
        c.extend([g(b), g(b + 1), g(b + 2), g(b + 3), g(b + 4)].map(String::from));
        c.extend([selftest.to_string(), fail, g(b + 7).to_string()]);
    }
    let refs: Vec<&str> = c.iter().map(String::as_str).collect();
    format!("R{}", crate::health::canary(&refs))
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

    #[test]
    fn manifest_ceiling_states() {
        assert_eq!(manifest_ceiling("{\"rollout_percent\":40}"), (40.0, 0));
        assert_eq!(manifest_ceiling("{\"rollout_percent\":101}"), (100.0, 2));
        assert_eq!(manifest_ceiling("nope"), (100.0, 1));
        assert_eq!(manifest_ceiling("null"), (100.0, 1));
        assert_eq!(manifest_ceiling("[]"), (100.0, 2));
    }

    #[test]
    fn offer_major_needs_allowance_and_ids_may_hold_unit_separator() {
        let m = "{\"rollout_percent\":100}";
        let f = |allowed: &str| offer(&["a\x1fb", "p", "1.0.0", "0", "major", "0", "0", allowed, "", "", m]);
        assert_eq!(f("1"), "10");
        assert_eq!(f("0"), "00");
        assert_eq!(offer(&["a", "p", "1", "1", "patch", "0", "0", "0", "hold", "", "bad"]), "01");
    }

    #[test]
    fn rollout_not_promoted_and_major() {
        assert_eq!(rollout(&["patch", "0", "0", "0", "", ""]), "0:");
        assert_eq!(rollout(&["major", "0", "5", "1", "", "{}"]), "2:");
    }

    #[test]
    fn watch_bad_summary_is_an_error_answer() {
        let a = ["0", "60", "3", "0.5", "0", "0", "0", "", "1", "id", "1", "0", "0", "0", "1", "not json", "0"];
        assert_eq!(watch(&a), "Es0");
    }

    #[test]
    fn bucket_pins_the_old_lanes_test_case() {
        assert_eq!(rollout_bucket("agent-1", "dl-agent", "1.4.0"), 14);
    }
}
