//! Capture over the dl-rt/1 session (RT-1318 S5/S6) against the in-process fake session
//! server of `session_support`: frames, acks, resume, fallback to POST, and the capture
//! wake that sends a new batch at once.

mod outbox_support;
mod session_support;
mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_agent_pda_sync::capture::{BatchStore, OutboxBatchStore, UploadWake};
use dl_agent_pda_sync::config::SessionOptions;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::SyncBatch;
use dl_agent_pda_sync::hosting::services::{IdleWait, LoopService, UploaderService};
use dl_agent_pda_sync::outbox::{EnqueueResult, UploadCycleResult};
use dl_agent_pda_sync::session::client_for;
use dl_agent_pda_sync::util::ctx::Ctx;
use outbox_support::agent;
use session_support::{Fx, STREAM, T_DETECTED, T_READ, batch};

#[test]
fn batches_go_as_frames_and_are_deleted_on_the_ack() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    fx.enqueue(3);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    // Signed upgrade like the command socket: bearer of the token exchange, fresh nonce,
    // timestamp and signature.
    let (headers, authorized) = fx.hub(|h| (h.upgrades[0].clone(), h.authorized.clone()));
    assert_eq!(authorized, [true]);
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    assert_eq!(header("Authorization").as_deref(), Some("Bearer jwt-1"));
    for name in ["X-Sync-Timestamp", "X-Sync-Nonce", "X-Sync-Signature"] {
        assert!(header(name).is_some_and(|v| !v.is_empty()), "{name}");
    }
    assert_eq!(fx.hub(|h| h.frames.clone()), [vec![1, 2, 3]]);
    assert_eq!(fx.cloud.applied_seqs(), [1, 2, 3]);
    assert_eq!(fx.posts(), 0, "nothing was posted");
    // Same JSON body as the POST (t_sent stamped), the detect/read stamps in the header.
    let (exts, payloads) = fx.hub(|h| (h.exts.clone(), h.payloads.clone()));
    for (ext, body) in exts.iter().zip(&payloads) {
        assert_eq!(ext.t_detected_us, Some(T_DETECTED as u64));
        assert_eq!(ext.t_read_us, Some(T_READ as u64));
        assert!(body.contains("\"t_sent\":"), "{body}");
        assert!(SyncBatch::from_json(body).is_ok());
    }
    // Acked once: more cycles send nothing again.
    for _ in 0..3 {
        assert_eq!(fx.cycle(), UploadCycleResult::Idle);
    }
    assert_eq!(fx.hub(|h| h.frames.concat()), [1, 2, 3]);
}

#[test]
fn a_large_frame_is_sent_gzip() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    let uploader = fx.uploader.take().unwrap();
    // Every batch of the fixture is over one byte.
    fx.uploader = Some(uploader.with_gzip_min_bytes(1));
    fx.enqueue(2);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    let (sizes, payloads) = fx.hub(|h| (h.wire_bytes.clone(), h.payloads.clone()));
    assert!(
        sizes
            .iter()
            .zip(&payloads)
            .all(|(wire, json)| *wire < json.len())
    );
    assert_eq!(sizes.len(), 2);
    assert_eq!(fx.cloud.applied_seqs(), [1, 2]);
}

#[test]
fn reconnect_resumes_and_resends_only_the_unacked_frames() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    // The cloud acks frame 1, then the connection drops; POST is down meanwhile.
    fx.hub(|h| {
        h.ack_through = 1;
        h.drop_after = Some(3);
    });
    fx.cloud.with(|s| s.fail_next_batches = 1000);
    fx.enqueue(3);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    let (resumed, frames, dups, errors) = fx.hub(|h| {
        (
            h.resumed_from.clone(),
            h.frames.clone(),
            h.duplicates,
            h.errors.clone(),
        )
    });
    assert_eq!(
        resumed,
        [0, 1],
        "the second connection resumes after the ack"
    );
    assert_eq!(
        frames,
        [vec![1, 2, 3], vec![2, 3]],
        "only the unacked frames go again"
    );
    assert_eq!(dups, 0);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(fx.cloud.applied_seqs(), [1, 2, 3]);
}

#[test]
fn a_close_from_the_cloud_falls_back_to_post() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    fx.hub(|h| {
        h.ack_through = 0;
        h.close_after = Some(1);
    });
    fx.enqueue(3);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert!(fx.posts() >= 1);
    assert_eq!(
        fx.cloud.applied_seqs(),
        [1, 2, 3],
        "each batch applied once"
    );
    assert!(
        fx.session_logs()
            .iter()
            .any(|l| l.contains("the cloud closed the session")),
        "{:?}",
        fx.session_logs()
    );
}

#[test]
fn a_refused_upgrade_falls_back_to_post() {
    for status in [404, 401] {
        let mut fx = Fx::new(Some(Duration::from_secs(5)));
        fx.hub(|h| h.reject = Some(status));
        fx.enqueue(2);
        fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
        assert_eq!(fx.cloud.applied_seqs(), [1, 2], "HTTP {status}");
        assert_eq!(fx.posts(), 2, "HTTP {status}");
        assert!(fx.hub(|h| !h.upgrades.is_empty()), "HTTP {status}");
        assert!(fx.hub(|h| h.frames.concat().is_empty()), "HTTP {status}");
    }
}

#[test]
fn no_ack_within_the_timeout_falls_back_to_post() {
    let mut fx = Fx::new(Some(Duration::from_millis(300)));
    fx.hub(|h| h.ack_through = 0);
    fx.enqueue(2);
    let start = Instant::now();
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(fx.hub(|h| h.frames[0].clone()), [1, 2]);
    assert_eq!(fx.cloud.applied_seqs(), [1, 2]);
    assert_eq!(fx.posts(), 2);
    assert!(
        fx.session_logs()
            .iter()
            .any(|l| l.contains("no ack within 300 ms"))
    );
}

#[test]
fn a_restarted_agent_continues_after_the_cloud_hwm() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    // An earlier process got frames 1..=7 acknowledged.
    fx.hub(|h| h.hwm = 7);
    fx.cycle_until("the re-based resume", |fx| {
        fx.hub(|h| h.resumed_from.len() >= 2)
    });
    assert_eq!(fx.hub(|h| h.resumed_from.clone()), [0, 7]);
    fx.enqueue(1);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert_eq!(fx.hub(|h| h.frames.last().cloned().unwrap()), [8]);
    assert_eq!(fx.cloud.applied_seqs(), [1]);
    assert_eq!(fx.posts(), 0);
}

#[test]
fn flag_off_posts_and_never_opens_a_session() {
    let o = SessionOptions::default();
    assert!(!o.enabled);
    let mut fx = Fx::new(None);
    let a = agent(&fx.env, &fx.cloud);
    assert!(
        client_for(
            &o,
            &a.http,
            &a.tokens,
            &fx.env.retry,
            &fx.env.log,
            &dl_agent_pda_sync::session::command_slot(),
        )
        .is_none()
    );
    fx.enqueue(2);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert_eq!(fx.cloud.applied_seqs(), [1, 2]);
    assert_eq!(fx.posts(), 2);
    assert!(fx.hub(|h| h.upgrades.is_empty()));
}

#[test]
fn a_queued_batch_wakes_the_idle_uploader_at_once() {
    let mut fx = Fx::new(Some(Duration::from_secs(5)));
    let wake = Arc::new(UploadWake::new());
    let store = OutboxBatchStore::new(fx.outbox.clone(), None).with_wake(wake.clone());
    let agent_id = fx.agent_id();
    let enqueue = |store: &OutboxBatchStore| {
        let r = store
            .enqueue(STREAM, &mut |seq| batch(&agent_id, "Invoice", seq))
            .unwrap();
        assert_eq!(r, EnqueueResult::Queued);
    };
    // Every queued batch pulses the wake.
    assert!(!wake.wait(Duration::ZERO, &Ctx::background()));
    enqueue(&store);
    assert!(
        wake.wait(Duration::ZERO, &Ctx::background()),
        "enqueue pulsed the wake"
    );
    // That batch opens the session.
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    let mut service = UploaderService {
        uploader: fx.uploader.take().unwrap(),
        batches_per_cycle: 10,
        retry: fx.env.retry.clone(),
        wake: Some(wake.clone() as Arc<dyn IdleWait>),
    };
    let ctx = Ctx::background().child();
    let run = {
        let ctx = ctx.clone();
        std::thread::spawn(move || service.run_loop(&ctx).map_err(|e| e.to_string()))
    };
    for n in 2..=4 {
        // The loop is in its 1 s idle wait by now; without the wake the batch would wait
        // for the end of it.
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        enqueue(&store);
        while fx.cloud.applied_seqs().len() < n {
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "batch {n} waited for the idle tick"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    ctx.cancel();
    run.join().unwrap().unwrap();
    assert_eq!(fx.cloud.applied_seqs(), [1, 2, 3, 4]);
    assert_eq!(fx.posts(), 0, "all went as frames");
    assert_eq!(fx.hub(|h| h.frames.concat()), [1, 2, 3, 4]);
}
