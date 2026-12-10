//! Frames the cloud refuses over the dl-rt/1 session (RT-1318 S6): a `refuse` settles the
//! row exactly as the same answer to its POST does (quarantined, parked or renumbered), the
//! session stays up, a refusal lost with the link is replayed on the resume, and a stream
//! renumbered by a POST 409 while frames of it are unacknowledged never has those stale
//! frames resent.

mod outbox_support;
mod session_support;
mod support;

use std::time::Duration;

use dl_agent_pda_sync::outbox::UploadCycleResult;
use session_support::{Fx, STREAM};

const INVALID: &str = "{\"result\":400,\"code\":\"SYNC_BATCH_INVALID\",\"message\":\"Invoice: column total is not a number\"}";

fn quarantined(fx: &Fx) -> i64 {
    fx.outbox.quarantined_count().unwrap()
}

fn applied_seqs(fx: &Fx) -> Vec<i64> {
    fx.cloud.applied_seqs()
}

#[test]
fn a_refused_frame_is_quarantined_like_its_post_and_the_session_stays_up() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    fx.hub(|h| h.refuse_next.push_back((400, INVALID.into())));
    fx.enqueue_tables(&["Bad", "Good"]);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    // Bad is quarantined as a 400 POST answer would; the cloud then expects #1 again, so
    // its 409 for Good renumbers Good to #1 (a quarantined gap), and Good is applied.
    assert_eq!(quarantined(&fx), 1);
    assert_eq!(fx.applied_tables(), ["Good"]);
    assert_eq!(applied_seqs(&fx), [1]);
    assert_eq!(fx.posts(), 0, "nothing went by POST");
    let (upgrades, frames, errors, refusals) = fx.hub(|h| {
        (
            h.upgrades.len(),
            h.frames.clone(),
            h.errors.clone(),
            h.refusals.keys().copied().collect::<Vec<_>>(),
        )
    });
    assert_eq!(upgrades, 1, "the session stayed up");
    assert_eq!(frames, [vec![1, 2, 3]], "Good went again as a new frame");
    assert_eq!(refusals, [1, 2]);
    assert!(errors.is_empty(), "{errors:?}");
    let logs = fx.all_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("refused over the session as frame 1 (HTTP 400)")),
        "{logs:?}"
    );
    // Settled once: later cycles send nothing.
    for _ in 0..3 {
        assert_eq!(fx.cycle(), UploadCycleResult::Idle);
    }
    assert_eq!(fx.hub(|h| h.frames.concat()), [1, 2, 3]);
}

#[test]
fn a_frame_refused_for_a_missing_parent_parks_its_stream_once() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    fx.cloud.with(|s| {
        s.parent_pending
            .insert(STREAM.to_owned(), "checks".to_owned());
    });
    fx.enqueue_tables(&["InvoiceLine", "InvoiceLine"]);
    fx.cycle_until("both refusals", |fx| {
        fx.cloud.with(|s| s.parent_pending_answers) == 2 && fx.hub(|h| h.refusals.len()) == 2
    });
    // The second refusal may still be on its way: settle what came back.
    let start = std::time::Instant::now();
    while fx.cycle() != UploadCycleResult::Idle {
        assert!(start.elapsed() < Duration::from_secs(5), "never idle");
    }
    // Both rows wait in the outbox for the parent, as after a 424 POST answer.
    assert_eq!(fx.depth(), 2);
    assert_eq!(quarantined(&fx), 0);
    assert_eq!(fx.posts(), 0);
    assert_eq!(fx.hub(|h| h.frames.clone()), [vec![1, 2]]);
    let parked = fx
        .all_logs()
        .iter()
        .filter(|l| l.contains("waits for parent stream checks"))
        .count();
    assert_eq!(
        parked, 1,
        "one wait, as POST sends no later batch of a parked stream"
    );
    // Parked: nothing goes until the parent arrives.
    for _ in 0..3 {
        assert_eq!(fx.cycle(), UploadCycleResult::Idle);
    }
    assert_eq!(fx.hub(|h| h.frames.concat()), [1, 2]);
    assert!(fx.hub(|h| h.errors.is_empty()));
}

#[test]
fn a_seq_gap_refusal_renumbers_the_stream_and_drops_its_stale_frames() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    fx.enqueue_tables(&["Lost", "A", "B"]);
    fx.lose_oldest();
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    // A#2 and B#3 went as frames 1 and 2 and came back 409 (expected #1): the stream is
    // renumbered once, the stale frame 2 is dropped, A#1 and B#2 go as frames 3 and 4.
    assert_eq!(fx.applied_tables(), ["A", "B"]);
    assert_eq!(applied_seqs(&fx), [1, 2]);
    assert_eq!(fx.posts(), 0);
    assert_eq!(fx.hub(|h| h.frames.clone()), [vec![1, 2, 3, 4]]);
    let renumbered = fx
        .all_logs()
        .iter()
        .filter(|l| l.contains("renumbering the queued batches"))
        .count();
    assert_eq!(renumbered, 1);
    assert!(fx.hub(|h| h.errors.is_empty()));
}

#[test]
fn a_refusal_lost_with_the_link_is_replayed_on_the_resume() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    // The cloud stores the refusal of frame 1, then the link drops before it is sent; POST
    // is down meanwhile.
    fx.hub(|h| {
        h.refuse_next.push_back((400, INVALID.into()));
        h.lose_after = Some(1);
    });
    fx.cloud.with(|s| s.fail_next_batches = 1000);
    fx.enqueue(1);
    fx.cycle_until("the replayed refusal", |fx| quarantined(fx) == 1);
    assert_eq!(fx.depth(), 0);
    let (resumed, replayed, frames, errors) = fx.hub(|h| {
        (
            h.resumed_from.clone(),
            h.replayed.clone(),
            h.frames.clone(),
            h.errors.clone(),
        )
    });
    assert_eq!(resumed[..2], [0, 0]);
    assert_eq!(replayed, [1], "sent again before the resume_ok");
    assert_eq!(frames[..2], [vec![1], vec![]], "frame 1 is not sent again");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(applied_seqs(&fx).is_empty());
}

#[test]
fn a_post_409_with_older_frames_unacked_never_resends_the_stale_frames() {
    // The cloud answers no frame, so the session gives up after 300 ms and the cycle posts;
    // later upgrades are refused until the test lets them through.
    let mut fx = Fx::new(Some(Duration::from_millis(300)));
    fx.hub(|h| {
        h.ack_through = 0;
        h.accept_upgrades = Some(1);
    });
    fx.enqueue_tables(&["Lost", "A", "B"]);
    fx.lose_oldest();
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    // A#2's POST got 409 (expected #1): the stream was renumbered and posted as A#1, B#2
    // while frames 1 (A#2) and 2 (B#3) were still unacknowledged.
    assert_eq!(fx.applied_tables(), ["A", "B"]);
    assert_eq!(fx.hub(|h| h.frames.clone())[0], [1, 2]);
    // The session comes back: a resume must not resend the stale frames (B#3 would be
    // applied, and the next real #3 dropped as its duplicate).
    fx.hub(|h| {
        h.accept_upgrades = None;
        h.ack_through = u64::MAX;
    });
    fx.enqueue_tables(&["C"]);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert_eq!(fx.applied_tables(), ["A", "B", "C"]);
    assert_eq!(applied_seqs(&fx), [1, 2, 3]);
    let (frames, errors) = fx.hub(|h| (h.frames.clone(), h.errors.clone()));
    assert_eq!(frames.last().unwrap(), &[1], "only C, as a fresh frame 1");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        fx.all_logs()
            .iter()
            .any(|l| l.contains("unacknowledged capture frames dropped")),
        "{:?}",
        fx.all_logs()
    );
}
