//! RT-1754: an HL cancel also cancels the front-desk room splits of the booking. The front desk
//! splits an HL stay into more rooms by copying the folio into the same ConfirmNum; the copy keeps
//! Booker (OTA ref) but has no ExternalConfirmNumber, so the keyed lookup never sees it and the
//! PMS kept a room for a cancelled booking (V-Hotel TR7D4E17944701930, folio 501749).

use super::*;
use crate::jobmodel::ACTION_CANCEL;
use crate::pms::FOLIO_LOG_CANCEL;

fn day(d: u8) -> DateTime {
    Date::new(2027, 2, d).expect("valid").midnight()
}

fn split_cancel_job() -> Job {
    Job {
        booking_id: "TR1".into(),
        booker: "OTA-1".into(),
        action: ACTION_CANCEL.into(),
        check_in: "2027-02-17".into(),
        check_out: "2027-02-20".into(),
        ..Job::default()
    }
}

fn keyed_folio() -> Folio {
    Folio {
        id: 1,
        folio_num: 501734.0,
        confirm_num: 5001288.0,
        external_confirm_number: Some("OTA-1".into()),
        booker: "OTA-1".into(),
        room_code: "803".into(),
        book_status: 1,
        folio_status: 1,
        arrival_date: day(17),
        departure_date: day(20),
        ..Folio::default()
    }
}

fn staff_split() -> Folio {
    Folio {
        id: 2,
        folio_num: 501749.0,
        confirm_num: 5001288.0,
        external_confirm_number: None,
        booker: "OTA-1".into(),
        room_code: "805".into(),
        book_status: 1,
        folio_status: 1,
        arrival_date: day(17),
        departure_date: day(20),
        ..Folio::default()
    }
}

fn split_repo(keyed: Folio, by_booker: Vec<Folio>) -> Arc<FakeRepo> {
    let repo = FakeRepo::new();
    {
        let mut s = repo.st();
        s.folios_by_ext = Some(HashMap::from([("OTA-1".to_string(), vec![keyed.clone()])]));
        let mut all = vec![keyed];
        all.extend(by_booker);
        s.folios_by_booker = Some(HashMap::from([("OTA-1".to_string(), all)]));
    }
    repo
}

fn cancelled_nums(repo: &FakeRepo) -> Vec<f64> {
    repo.st()
        .cancelled
        .iter()
        .flatten()
        .map(|f| f.folio_num)
        .collect()
}

#[test]
fn cancel_also_cancels_front_desk_split() {
    let repo = split_repo(keyed_folio(), vec![staff_split()]);
    let res = new_reconciler(&repo)
        .apply(&split_cancel_job())
        .expect("apply");
    {
        let s = repo.st();
        assert_eq!(s.cancelled.len(), 1, "ONE transaction");
        assert_eq!(s.cancelled[0].len(), 2, "keyed folio and split together");
    }
    assert!(res.completed && !res.needs_manual, "{res:?}");
    assert_eq!(res.folios.len(), 2, "result lists both folios");
    let split_log = repo
        .st()
        .folio_logs_any
        .iter()
        .find(|l| l.folio_num == 501749.0 && l.field == FOLIO_LOG_CANCEL)
        .map(|l| l.new.clone())
        .unwrap_or_default();
    assert!(
        split_log.contains("room split") && split_log.contains("501734"),
        "split cancel names the keyed folio: {split_log:?}"
    );
}

#[test]
fn cancel_keeps_booker_folio_of_other_confirmation() {
    let other = Folio {
        confirm_num: 5009999.0,
        ..staff_split()
    };
    let repo = split_repo(keyed_folio(), vec![other]);
    new_reconciler(&repo)
        .apply(&split_cancel_job())
        .expect("apply");
    assert_eq!(cancelled_nums(&repo), vec![501734.0]);
}

#[test]
fn cancel_skips_split_without_confirm_num() {
    let keyed = Folio {
        confirm_num: 0.0,
        ..keyed_folio()
    };
    let split = Folio {
        confirm_num: 0.0,
        ..staff_split()
    };
    let repo = split_repo(keyed, vec![split]);
    new_reconciler(&repo)
        .apply(&split_cancel_job())
        .expect("apply");
    assert_eq!(
        cancelled_nums(&repo),
        vec![501734.0],
        "ConfirmNum 0 proves nothing"
    );
}

#[test]
fn cancel_leaves_checked_in_split_but_cancels_keyed() {
    let split = Folio {
        folio_status: 2,
        ..staff_split()
    };
    let repo = split_repo(keyed_folio(), vec![split]);
    let res = new_reconciler(&repo)
        .apply(&split_cancel_job())
        .expect("apply");
    assert_eq!(cancelled_nums(&repo), vec![501734.0]);
    assert!(res.completed && !res.needs_manual, "{res:?}");
}

#[test]
fn cancel_split_lookup_error_retries() {
    let repo = split_repo(keyed_folio(), vec![staff_split()]);
    repo.st().get_folios_by_booker_err = Some("booker lookup failed".into());
    let got = new_reconciler(&repo).apply(&split_cancel_job());
    assert!(got.is_err(), "a failed split lookup fails the job (retry)");
    assert!(
        cancelled_nums(&repo).is_empty(),
        "nothing cancelled on a lookup error"
    );
}
