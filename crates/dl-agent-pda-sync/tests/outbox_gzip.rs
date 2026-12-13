//! RT-1318: a large batch is uploaded gzip compressed (the signature covers the
//! compressed bytes), a small one plain, and `with_gzip_min_bytes(0)` sends all plain.

mod outbox_support;
mod support;

use std::sync::Arc;

use dl_agent_pda_sync::config::time::SharedClock;
use dl_agent_pda_sync::contracts::StrMap;
use dl_agent_pda_sync::contracts::wire::{BatchHops, SyncBatch, SyncMode, SyncRow, wire_version};
use dl_agent_pda_sync::outbox::{BatchUploader, EnqueueResult, SqliteOutbox, UploadCycleResult};
use dl_agent_pda_sync::util::ctx::Ctx;
use outbox_support::{FakeCloud, agent};
use support::TestEnv;

/// Uploads a one-row batch and a 400-row batch; returns the fake cloud.
fn upload(min_bytes: Option<i32>) -> FakeCloud {
    let env = TestEnv::new();
    let cloud = FakeCloud::start();
    let agent = agent(&env, &cloud);
    let outbox = Arc::new(SqliteOutbox::open(env.paths.outbox_db(), i64::MAX, &env.log).unwrap());
    let mut uploader = BatchUploader::new(
        outbox.clone(),
        agent.http.clone(),
        agent.tokens.clone(),
        &env.log,
        Some(env.time.clone() as SharedClock),
        Some(15),
    );
    if let Some(min) = min_bytes {
        uploader = uploader.with_gzip_min_bytes(min);
    }
    let agent_id = cloud.agent_id.to_string();
    for rows in [1, 400] {
        let queued = outbox
            .enqueue(
                "open_checks",
                |seq| SyncBatch {
                    agent_id: agent_id.clone(),
                    stream: "open_checks".into(),
                    seq,
                    mapper_ver: wire_version::MAPPER,
                    table: "Invoice".into(),
                    mode: SyncMode::Delta,
                    rows: (0..rows)
                        .map(|i| SyncRow {
                            key: [("id".to_owned(), Some(format!("{seq}-{i}")))]
                                .into_iter()
                                .collect::<StrMap>(),
                            columns: StrMap::new(),
                            hash: "h".into(),
                            src_ver: seq,
                        })
                        .collect(),
                    tombstones: vec![],
                    watermark: None,
                    hops: BatchHops::default(),
                },
                true,
            )
            .unwrap();
        assert_eq!(queued, EnqueueResult::Queued);
    }
    assert_eq!(
        uploader.run_cycle(10, &Ctx::background()).unwrap(),
        UploadCycleResult::Progress
    );
    let applied: Vec<usize> = cloud.with(|c| c.applied.iter().map(|b| b.rows.len()).collect());
    assert_eq!(applied, [1, 400]);
    assert!(cloud.with(|c| c.rejections.is_empty()));
    cloud
}

#[test]
fn a_large_batch_is_posted_gzip_and_a_small_one_plain() {
    let bodies = upload(None).with(|c| c.batch_bodies.clone());
    let [small, large] = bodies[..] else {
        panic!("{bodies:?}");
    };
    assert_eq!((small.0, small.1), (false, small.2));
    assert!(large.0, "{large:?}");
    println!(
        "400 rows: {} bytes of JSON, {} on the wire",
        large.2, large.1
    );
    assert!(large.1 * 4 < large.2, "{large:?}");
}

#[test]
fn zero_turns_compression_off() {
    let bodies = upload(Some(0)).with(|c| c.batch_bodies.clone());
    assert_eq!(bodies.len(), 2);
    assert!(
        bodies
            .iter()
            .all(|(gzip, wire, json)| !gzip && wire == json)
    );
}
