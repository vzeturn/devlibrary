//! RT-2334: port of the Go agent's `applyRecollect` (azolo-einvoice 6d074370, RT-2103).
//!
//! Agents before RT-2051 pushed bills whose folio header was not read; the hub holds
//! them as DRAFTs with an empty `invoice_type`/`code_mode` and the agent marked them
//! collected (`MMEI_Collected` Ok=1 + SourceHash). Their source never changes, so the
//! select procedures skip them forever. The hub lists such bills in its config as
//! `recollect` (FO:/POS: refs, at most 50); the agent clears their marker to Ok=0
//! once per process so the next cycle re-selects, fetches and re-pushes them.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use dl_json::Value;

use crate::log::{self, V};
use crate::sql::{CollectKey, Sql};

/// Stored in `MMEI_Collected.Message` for a marker the hub asked to clear (Go's text).
pub const RECOLLECT_MESSAGE: &str =
    "recollect: hub holds this bill as a DRAFT with an empty header (RT-2103)";

/// Bound on the marker updates of one config refresh (Go `recollectTimeout`).
const RECOLLECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Most refs read from one config (the hub sends at most 50).
pub const RECOLLECT_MAX: usize = 50;

/// The config's `recollect` array as strings; absent, null or not an array is empty
/// (older hubs omit it), non-string entries are dropped.
pub fn parse_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| r.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `splitSourceRef` restricted to what recollect accepts: `FO:<id>` or `POS:<id>`
/// with a non-empty id. Anything else is `None`.
pub fn parse_ref(source_ref: &str) -> Option<CollectKey> {
    let (source, id) = source_ref.split_once(':')?;
    if id.is_empty() || !matches!(source, "FO" | "POS") {
        return None;
    }
    Some(CollectKey {
        source: source.to_owned(),
        id: id.to_owned(),
    })
}

/// The refs whose marker this process already cleared.
#[derive(Debug, Default)]
pub struct Recollect {
    done: HashSet<String>,
}

impl Recollect {
    /// Clears the marker of each listed ref not cleared yet in this process, through
    /// `mark` (Ok=0 with [`RECOLLECT_MESSAGE`]). A malformed or non-FO/POS ref is
    /// logged and skipped; a failed clear is logged and retried on the next refresh.
    /// Only the first [`RECOLLECT_MAX`] refs are read. Returns how many were cleared.
    pub fn apply(
        &mut self,
        refs: &[String],
        mut mark: impl FnMut(&CollectKey) -> Result<(), String>,
    ) -> usize {
        let mut cleared = 0;
        for r in refs.iter().take(RECOLLECT_MAX) {
            if self.done.contains(r) {
                continue;
            }
            let Some(key) = parse_ref(r) else {
                log::warn(
                    "recollect: skipped a source_ref that is not FO or POS",
                    &[("source_ref", V::S(r))],
                );
                continue;
            };
            if let Err(e) = mark(&key) {
                log::error(
                    "recollect: clear collected marker failed",
                    &[("source_ref", V::S(r)), ("error", V::S(&e))],
                );
                continue;
            }
            self.done.insert(r.clone());
            cleared += 1;
            log::info(
                "recollect: collected marker cleared; the bill is collected again next cycle",
                &[("source_ref", V::S(r))],
            );
        }
        if let Some(n) = summary_count(cleared) {
            log::info(
                "recollect: collected markers reset",
                &[("count", V::I(n)), ("listed", V::I(refs.len() as i64))],
            );
        }
        cleared
    }

    /// [`Recollect::apply`] against the SMILE databases (`MarkCollected` Ok=0), all
    /// updates of one refresh under one 30 s budget.
    pub fn apply_sql(&mut self, sql: &Sql, refs: &[String]) -> usize {
        if refs.is_empty() {
            return 0;
        }
        let deadline = Instant::now() + RECOLLECT_TIMEOUT;
        self.apply(refs, |key| {
            let left = budget_left(deadline, Instant::now())?;
            sql.mark_collected(key, false, RECOLLECT_MESSAGE, left)
        })
    }
}

/// The count for the one summary line of a refresh: none when nothing was reset, so
/// an absent or already-handled list logs nothing.
fn summary_count(cleared: usize) -> Option<i64> {
    (cleared > 0).then(|| i64::try_from(cleared).unwrap_or(i64::MAX))
}

/// Time left before `deadline`, or an error once it is spent: dl-tds reads a zero
/// timeout as "no timeout", so a spent budget must never reach `mark_collected`. The
/// error keeps the ref out of `done`, so it is retried on the next refresh.
fn budget_left(deadline: Instant, now: Instant) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(now);
    if left.is_zero() {
        return Err("recollect: 30 s budget spent".into());
    }
    Ok(left)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn key(source: &str, id: &str) -> CollectKey {
        CollectKey {
            source: source.into(),
            id: id.into(),
        }
    }

    #[test]
    fn clears_fo_and_pos_once_per_process_and_skips_malformed() {
        // Go recollect_test.go: FO:94771 and POS:C1/12 cleared, "bogus" and "XX:1" skipped.
        let list = refs(&[
            "FO:94771",
            "POS:C1/12",
            "bogus",
            "XX:1",
            "FO:",
            ":1",
            "fo:1",
        ]);
        let mut r = Recollect::default();
        let mut calls = Vec::new();
        let n = r.apply(&list, |k| {
            calls.push(k.clone());
            Ok(())
        });
        assert_eq!(n, 2);
        assert_eq!(calls, vec![key("FO", "94771"), key("POS", "C1/12")]);
        // Second refresh with the same list: nothing cleared again.
        assert_eq!(r.apply(&list, |_| panic!("re-cleared")), 0);
    }

    #[test]
    fn summary_line_only_when_markers_were_reset() {
        assert_eq!(summary_count(0), None);
        assert_eq!(summary_count(2), Some(2));
        // Absent field: empty list, nothing cleared, no SQL and no summary.
        let mut r = Recollect::default();
        assert_eq!(r.apply(&[], |_| panic!("no-op expected")), 0);
    }

    #[test]
    fn config_list_parses_strings_only() {
        let v = dl_json::parse_slice(br#"{"recollect":["FO:1",2,null,"POS:C1/12"]}"#).unwrap();
        assert_eq!(parse_list(v.get("recollect")), refs(&["FO:1", "POS:C1/12"]));
        let none = dl_json::parse_slice(br#"{"recollect":null}"#).unwrap();
        assert!(parse_list(none.get("recollect")).is_empty());
        assert!(parse_list(none.get("absent")).is_empty());
    }

    #[test]
    fn spent_budget_is_an_error_never_a_zero_timeout() {
        let now = Instant::now();
        assert_eq!(
            budget_left(now, now).unwrap_err(),
            "recollect: 30 s budget spent"
        );
        assert!(budget_left(now, now + Duration::from_secs(1)).is_err());
        assert_eq!(
            budget_left(now + Duration::from_secs(5), now).unwrap(),
            Duration::from_secs(5)
        );
        // The ref whose clear hit the spent budget stays pending and is retried.
        let list = refs(&["FO:1"]);
        let mut r = Recollect::default();
        assert_eq!(r.apply(&list, |_| budget_left(now, now).map(|_| ())), 0);
        assert_eq!(r.apply(&list, |_| Ok(())), 1);
    }

    #[test]
    fn absent_or_empty_list_does_nothing() {
        let mut r = Recollect::default();
        assert_eq!(r.apply(&[], |_| panic!("called")), 0);
    }

    #[test]
    fn failed_clear_is_retried_on_the_next_refresh() {
        let list = refs(&["FO:1"]);
        let mut r = Recollect::default();
        assert_eq!(r.apply(&list, |_| Err("timeout".into())), 0);
        let mut calls = 0;
        assert_eq!(
            r.apply(&list, |_| {
                calls += 1;
                Ok(())
            }),
            1
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn at_most_fifty_refs_are_read() {
        let list: Vec<String> = (0..60).map(|i| format!("FO:{i}")).collect();
        let mut r = Recollect::default();
        let mut seen = Vec::new();
        assert_eq!(
            r.apply(&list, |k| {
                seen.push(k.id.clone());
                Ok(())
            }),
            RECOLLECT_MAX
        );
        assert_eq!(seen.first().map(String::as_str), Some("0"));
        assert_eq!(seen.last().map(String::as_str), Some("49"));
    }

    #[test]
    fn duplicate_ref_in_one_list_is_cleared_once() {
        let list = refs(&["POS:7", "POS:7"]);
        let mut r = Recollect::default();
        let mut calls = 0;
        r.apply(&list, |_| {
            calls += 1;
            Ok(())
        });
        assert_eq!(calls, 1);
    }
}
