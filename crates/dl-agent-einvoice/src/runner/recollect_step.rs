//! RT-2334: how one read or push result moves a due recollect key.

use super::CycleResult;
use crate::recollect::Recollect;
use crate::sql::CollectKey;

/// Counts one marked push result in `res`. RT-2334: a pushed key is settled; a push
/// error counts as a failed recollect attempt.
pub(super) fn after_push(
    rc: &mut Recollect,
    res: &mut CycleResult,
    key: &CollectKey,
    failed: bool,
    message: &str,
) {
    if failed {
        res.errored += 1;
        rc.failed(key, message);
    } else {
        res.pushed += 1;
        rc.settled(key);
    }
}

/// RT-2334: each empty-header skip counts as a failed recollect attempt.
pub(super) fn after_read(rc: &mut Recollect, no_header: &[CollectKey]) {
    for k in no_header {
        rc.failed(k, crate::fo::NO_HEADER);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(r: &mut Recollect, list: &[&str]) {
        let refs: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        r.apply(&refs, |_| Ok(()));
    }

    fn ck(source: &str, id: &str) -> CollectKey {
        CollectKey {
            source: source.into(),
            id: id.into(),
        }
    }

    #[test]
    fn recollect_key_settles_on_push_success() {
        let mut r = Recollect::default();
        let mut res = CycleResult::default();
        listed(&mut r, &["FO:1"]);
        after_push(&mut r, &mut res, &ck("FO", "1"), false, "");
        assert!(r.due("FO").is_empty());
        assert_eq!((res.pushed, res.errored), (1, 0));
    }

    #[test]
    fn recollect_key_settles_after_bounded_push_errors() {
        let mut r = Recollect::default();
        let mut res = CycleResult::default();
        listed(&mut r, &["FO:1"]);
        for _ in 1..crate::recollect::RECOLLECT_ATTEMPTS {
            after_push(&mut r, &mut res, &ck("FO", "1"), true, "hub rejected");
            assert_eq!(r.due("FO"), vec![ck("FO", "1")], "still due below N");
        }
        after_push(&mut r, &mut res, &ck("FO", "1"), true, "hub rejected");
        assert!(r.due("FO").is_empty(), "settled after N errors");
        assert_eq!(res.errored, i64::from(crate::recollect::RECOLLECT_ATTEMPTS));
    }

    #[test]
    fn recollect_key_settles_after_bounded_empty_headers() {
        let mut r = Recollect::default();
        listed(&mut r, &["POS:7", "FO:1"]);
        for _ in 0..crate::recollect::RECOLLECT_ATTEMPTS {
            after_read(&mut r, &[ck("POS", "7")]);
        }
        assert!(r.due("POS").is_empty());
        assert_eq!(r.due("FO"), vec![ck("FO", "1")], "other keys untouched");
    }

    #[test]
    fn recollect_key_pruned_when_hub_list_drops_it() {
        let mut r = Recollect::default();
        listed(&mut r, &["FO:1", "FO:2"]);
        listed(&mut r, &["FO:2"]);
        assert_eq!(r.due("FO"), vec![ck("FO", "2")]);
    }
}
