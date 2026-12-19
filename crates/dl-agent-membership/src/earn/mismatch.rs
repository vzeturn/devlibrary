//! The 24 h earn pair mismatch check (RT-3998, `EarnPairMismatchCheck` of the .NET agent).
//!
//! Compares the pairs `Earn:ChargeCodes` configures with the pairs SMILE derives, and the
//! pairs posted on folios in the last 24 h with the configured ones. It only logs: nothing
//! is blocked, changed or reported to the hub.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::folio::earn::EarnPair;
use crate::log::{self, V};

/// The look-back window and the pause between two checks.
pub const WINDOW: Duration = Duration::from_secs(24 * 3600);

/// What differs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mismatch {
    /// Configured pairs SMILE does not derive.
    pub configured_only: Vec<String>,
    /// Pairs SMILE derives that are not configured.
    pub derived_only: Vec<String>,
    /// Pairs posted inside the window that no configured pair covers.
    pub posted_uncovered: Vec<String>,
}

impl Mismatch {
    /// Nothing differs.
    pub fn is_empty(&self) -> bool {
        self.configured_only.is_empty()
            && self.derived_only.is_empty()
            && self.posted_uncovered.is_empty()
    }

    /// Writes one warning per kind of difference.
    pub fn log(&self) {
        for (what, items) in [
            (
                "PMS_EARN_PAIR_MISMATCH: configured earn pairs that SMILE does not derive",
                &self.configured_only,
            ),
            (
                "PMS_EARN_PAIR_MISMATCH: earn pairs SMILE derives that are not configured",
                &self.derived_only,
            ),
            (
                "PMS_EARN_PAIR_MISMATCH: pairs posted in the last 24h that no configured pair covers",
                &self.posted_uncovered,
            ),
        ] {
            if !items.is_empty() {
                log::warn(what, &[("pairs", V::S(&items.join(",")))]);
            }
        }
    }
}

/// `covers` holds `p` itself or the any-sub pair of its main code.
fn covered(covers: &[EarnPair], p: &EarnPair) -> bool {
    covers
        .iter()
        .any(|c| c.code == p.code && (c.sub.is_none() || c.sub == p.sub))
}

/// `p` is in `set`: an any-sub pair needs just its code there.
fn present(set: &[EarnPair], p: &EarnPair) -> bool {
    if p.sub.is_none() {
        set.iter().any(|c| c.code == p.code)
    } else {
        covered(set, p)
    }
}

/// Compares `configured` with `derived`, and the `posted` pairs (with the unix second
/// they were posted at) inside the 24 h before `now_unix` with `configured`.
pub fn check(
    configured: &[EarnPair],
    derived: &[EarnPair],
    posted: &[(EarnPair, i64)],
    now_unix: i64,
) -> Mismatch {
    let from = now_unix - WINDOW.as_secs() as i64;
    let mut m = Mismatch {
        configured_only: configured
            .iter()
            .filter(|p| !present(derived, p))
            .map(ToString::to_string)
            .collect(),
        derived_only: derived
            .iter()
            .filter(|p| !covered(configured, p))
            .map(ToString::to_string)
            .collect(),
        posted_uncovered: Vec::new(),
    };
    for (p, at) in posted {
        let name = p.to_string();
        if (from..=now_unix).contains(at)
            && !covered(configured, p)
            && !m.posted_uncovered.contains(&name)
        {
            m.posted_uncovered.push(name);
        }
    }
    m
}

/// Lets the check run once per [`WINDOW`].
#[derive(Debug, Default)]
pub struct Every24h(Mutex<Option<Instant>>);

impl Every24h {
    /// `true` (and the clock restarts) when no check ran in the last [`WINDOW`].
    pub fn due(&self, now: Instant) -> bool {
        let mut last = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|t| now.saturating_duration_since(t) < WINDOW) {
            return false;
        }
        *last = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(code: &str, sub: &str) -> EarnPair {
        EarnPair::of(code, Some(sub))
    }

    #[test]
    fn differences_are_listed_and_posted_pairs_count_only_inside_24h() {
        let now = 1_000_000;
        let configured = [p("110", "0"), EarnPair::any_sub("120")];
        let derived = [p("110", "0"), p("130", "0"), p("120", "5")];
        let posted = [
            (p("140", "0"), now - 3600),      // inside, uncovered
            (p("140", "0"), now - 7200),      // duplicate
            (p("150", "0"), now - 25 * 3600), // too old
            (p("120", "9"), now - 60),        // any-sub covers it
            (p("110", "0"), now - 60),        // covered
        ];
        let m = check(&configured, &derived, &posted, now);
        assert!(m.configured_only.is_empty(), "{m:?}");
        assert_eq!(m.derived_only, [p("130", "0").to_string()]);
        assert_eq!(m.posted_uncovered, [p("140", "0").to_string()]);
        assert!(!m.is_empty());
        m.log();
    }

    #[test]
    fn identical_sets_have_no_mismatch() {
        let s = [p("110", "0")];
        assert!(check(&s, &s, &[], 5).is_empty());
    }

    #[test]
    fn runs_once_per_24h() {
        let d = Every24h::default();
        let t = Instant::now();
        assert!(d.due(t));
        assert!(!d.due(t + Duration::from_secs(3600)));
        assert!(d.due(t + WINDOW));
    }
}
