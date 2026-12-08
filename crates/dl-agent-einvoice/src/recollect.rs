//! RT-2334: port of the Go agent's `applyRecollect` (azolo-einvoice 6d074370, RT-2103).
//!
//! Agents before RT-2051 pushed bills whose folio header was not read; the hub holds
//! them as DRAFTs with an empty `invoice_type`/`code_mode` and the agent marked them
//! collected (`MMEI_Collected` Ok=1 + SourceHash). Their source never changes, so the
//! select procedures skip them forever. The hub lists such bills in its config as
//! `recollect` (FO:/POS: refs, at most 50); the agent clears their marker to Ok=0
//! once per process so the next cycle re-selects, fetches and re-pushes them.
//!
//! Unlike Go, a cleared key is not left to the select alone: it is read directly
//! (see [`Recollect::due`]) until a push settles it. Live RT-2334: the select returns
//! only the newest `TOP @Limit` batch after `collect_from`, so a reset old bill
//! (FO:94771) stayed Ok=0 and was never re-selected. The direct read is bounded: a key
//! leaves `due` when a push succeeds, after [`RECOLLECT_ATTEMPTS`] failed attempts
//! (push error or empty header), or when the hub's list no longer holds it.

use std::collections::{HashMap, HashSet};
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

/// Failed attempts (push error or empty header) after which a due key is given up
/// for this process; it is then left to the normal select.
pub const RECOLLECT_ATTEMPTS: u32 = 3;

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
    /// Cleared keys still to be re-sent: read directly every cycle (never left to the
    /// select's newest-`TOP @Limit` / `collect_from` window, which can starve an old
    /// bill) until a push marks them Ok=1.
    due: Vec<CollectKey>,
    /// Failed attempts per due source_ref.
    attempts: HashMap<String, u32>,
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
        self.prune(refs);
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
            if !self.due.contains(&key) {
                self.due.push(key);
            }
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

    /// The cleared keys of `source` not yet re-sent.
    pub fn due(&self, source: &str) -> Vec<CollectKey> {
        self.due
            .iter()
            .filter(|k| k.source == source)
            .cloned()
            .collect()
    }

    /// A push marked `key` Ok=1: it no longer needs a direct read.
    pub fn settled(&mut self, key: &CollectKey) {
        self.due.retain(|k| k != key);
        self.attempts.remove(&key.source_ref());
    }

    /// A due `key` failed one attempt (`reason`: push error message or empty header).
    /// After [`RECOLLECT_ATTEMPTS`] failures it leaves `due` with one warning line.
    /// Returns true when it was given up now; a key not due is ignored.
    pub fn failed(&mut self, key: &CollectKey, reason: &str) -> bool {
        if !self.due.contains(key) {
            return false;
        }
        let r = key.source_ref();
        let n = self.attempts.entry(r.clone()).or_insert(0);
        *n += 1;
        if *n < RECOLLECT_ATTEMPTS {
            return false;
        }
        let n = *n;
        self.attempts.remove(&r);
        self.due.retain(|k| k != key);
        log::warn(
            "recollect: gave up re-sending after failed attempts; left to the normal select",
            &[
                ("source_ref", V::S(&r)),
                ("attempts", V::I(i64::from(n))),
                ("reason", V::S(reason)),
            ],
        );
        true
    }

    /// Keeps only the refs the latest hub list still holds: a ref the hub dropped is
    /// neither read directly nor counted any more (re-listed later, it is cleared again).
    fn prune(&mut self, refs: &[String]) {
        let listed: HashSet<&str> = refs
            .iter()
            .take(RECOLLECT_MAX)
            .map(String::as_str)
            .collect();
        self.done.retain(|r| listed.contains(r.as_str()));
        self.due
            .retain(|k| listed.contains(k.source_ref().as_str()));
        self.attempts.retain(|r, _| listed.contains(r.as_str()));
    }

    /// [`Recollect::apply`] against the SMILE databases (`MarkCollected` Ok=0), all
    /// updates of one refresh under one 30 s budget. An empty list only prunes.
    pub fn apply_sql(&mut self, sql: &Sql, refs: &[String]) -> usize {
        let deadline = Instant::now() + RECOLLECT_TIMEOUT;
        self.apply(refs, |key| {
            let left = budget_left(deadline, Instant::now())?;
            sql.mark_collected(key, false, RECOLLECT_MESSAGE, left)
        })
    }
}

/// The keys of one read: the due recollect keys first, then the selected ones not
/// already among them.
pub fn merge_keys(due: Vec<CollectKey>, selected: Vec<CollectKey>) -> Vec<CollectKey> {
    let mut out = due;
    for k in selected {
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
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
    fn cleared_keys_stay_due_until_a_push_settles_them() {
        // Live RT-2334: FO:94771 was reset to Ok=0 but the select's newest-TOP window
        // never returned it; a cleared key must be read directly until pushed Ok=1.
        let mut r = Recollect::default();
        r.apply(&refs(&["FO:94771", "POS:C1/12", "FO:5"]), |k| {
            if k.id == "5" {
                Err("timeout".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(
            r.due("FO"),
            vec![key("FO", "94771")],
            "failed clear is not due"
        );
        assert_eq!(r.due("POS"), vec![key("POS", "C1/12")]);
        // Still due on the next cycles (no once-only drain).
        assert_eq!(r.due("FO"), vec![key("FO", "94771")]);
        r.settled(&key("FO", "94771"));
        assert!(r.due("FO").is_empty());
        assert_eq!(r.due("POS"), vec![key("POS", "C1/12")]);
    }

    #[test]
    fn key_dropped_from_due_when_hub_list_no_longer_holds_it() {
        let mut r = Recollect::default();
        r.apply(&refs(&["FO:1", "FO:2", "POS:3"]), |_| Ok(()));
        assert_eq!(r.due("FO"), vec![key("FO", "1"), key("FO", "2")]);
        // Next refresh lists only FO:2: FO:1 and POS:3 are no longer read.
        assert_eq!(r.apply(&refs(&["FO:2"]), |_| panic!("re-cleared")), 0);
        assert_eq!(r.due("FO"), vec![key("FO", "2")]);
        assert!(r.due("POS").is_empty());
        // Empty (or absent) list: nothing left due.
        r.apply(&[], |_| panic!("called"));
        assert!(r.due("FO").is_empty());
        // Re-listed later: cleared again.
        assert_eq!(r.apply(&refs(&["FO:1"]), |_| Ok(())), 1);
        assert_eq!(r.due("FO"), vec![key("FO", "1")]);
    }

    #[test]
    fn failed_attempts_are_bounded_then_settled() {
        let mut r = Recollect::default();
        let list = refs(&["FO:1", "FO:2"]);
        r.apply(&list, |_| Ok(()));
        for _ in 1..RECOLLECT_ATTEMPTS {
            assert!(!r.failed(&key("FO", "1"), "push error"));
        }
        assert_eq!(r.due("FO"), vec![key("FO", "1"), key("FO", "2")]);
        assert!(r.failed(&key("FO", "1"), "empty header"), "gives up at N");
        assert_eq!(r.due("FO"), vec![key("FO", "2")]);
        // Given up: no further count, no second give-up line, not re-cleared while listed.
        assert!(!r.failed(&key("FO", "1"), "push error"));
        assert_eq!(r.apply(&list, |_| panic!("re-cleared")), 0);
        assert_eq!(r.due("FO"), vec![key("FO", "2")]);
        // A key not due (never cleared) is ignored.
        assert!(!r.failed(&key("POS", "9"), "push error"));
        // Success resets: a settled key's count is dropped.
        r.failed(&key("FO", "2"), "push error");
        r.settled(&key("FO", "2"));
        assert!(r.attempts.is_empty());
    }

    #[test]
    fn due_keys_lead_the_read_without_duplicates() {
        let got = merge_keys(
            vec![key("FO", "94771")],
            vec![key("FO", "99000"), key("FO", "94771"), key("FO", "98000")],
        );
        assert_eq!(
            got,
            vec![key("FO", "94771"), key("FO", "99000"), key("FO", "98000")]
        );
        // Select failed (no keys): the due keys are still read.
        assert_eq!(
            merge_keys(vec![key("FO", "1")], Vec::new()),
            vec![key("FO", "1")]
        );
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
