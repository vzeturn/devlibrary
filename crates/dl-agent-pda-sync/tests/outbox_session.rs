//! Capture over the dl-rt/1 session (RT-1318 S5) against an in-process fake session
//! server: a real WebSocket upgrade on the fake cloud, a `dl_agent_rt::Session` as the
//! cloud end (its capture high-water mark kept across connections like the cloud's
//! store), acks only for what the test lets it commit.

mod outbox_support;
mod support;

use std::io::Write;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dl_agent_pda_sync::config::SessionOptions;
use dl_agent_pda_sync::config::time::SharedClock;
use dl_agent_pda_sync::contracts::wire::{BatchHops, SyncBatch, SyncMode, SyncRow, wire_version};
use dl_agent_pda_sync::contracts::{StrMap, WireJson};
use dl_agent_pda_sync::outbox::{BatchUploader, EnqueueResult, SqliteOutbox, UploadCycleResult};
use dl_agent_pda_sync::session::{
    SESSION_CATEGORY, SessionClient, Settings, client_for, session_url,
};
use dl_agent_pda_sync::transport::RetryPolicy;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_rt::{
    Channel, ChannelReceiver, ChannelSender, CloseCode, Config, Event, Ext, Frame, Session,
};
use dl_ws::{Message, Role, WebSocket};
use outbox_support::{Agent, Cloud, FakeCloud, agent};
use support::TestEnv;

const STREAM: &str = "open_checks";
const T_DETECTED: i64 = 1_764_144_000_000_001;
const T_READ: i64 = 1_764_144_000_003_000;

/// The cloud end of the session: how it answers and what it saw.
#[derive(Default)]
struct Hub {
    /// Answer the upgrade with this status instead of 101.
    reject: Option<u16>,
    /// Commit (and so ack) capture frames up to this seq only.
    ack_through: u64,
    /// Drop the TCP connection (no close frame) after this many data frames, then ack all.
    drop_after: Option<usize>,
    /// Send a dl-rt/1 close after this many data frames.
    close_after: Option<usize>,
    /// The cloud's committed capture seq, kept across connections.
    hwm: u64,
    upgrades: Vec<Vec<(String, String)>>,
    authorized: Vec<bool>,
    /// The `last_acked` of the agent's capture `resume`, per connection.
    resumed_from: Vec<u64>,
    /// Capture data seqs received, per connection.
    frames: Vec<Vec<u64>>,
    exts: Vec<Ext>,
    payloads: Vec<String>,
    duplicates: u32,
    errors: Vec<&'static str>,
}

fn now_us() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap()
}

/// The batch semantics of `POST /sync/v1/batches`: a seen seq is a duplicate, the next one
/// is applied.
fn apply(cloud: &Mutex<Cloud>, payload: &[u8]) {
    let batch = SyncBatch::from_json(&String::from_utf8_lossy(payload)).unwrap();
    let mut st = cloud.lock().unwrap();
    let last = st.last_seq.get(&batch.stream).copied().unwrap_or(0);
    if batch.seq == last + 1 {
        st.last_seq.insert(batch.stream.clone(), batch.seq);
        st.applied.push(batch);
    } else if batch.seq > last + 1 {
        st.rejections
            .push(format!("gap {}#{}", batch.stream, batch.seq));
    }
}

fn serve(
    hub: &Mutex<Hub>,
    cloud: &Weak<Mutex<Cloud>>,
    mut stream: TcpStream,
    headers: Vec<(String, String)>,
    ok: bool,
) {
    let Some(cloud) = cloud.upgrade() else { return };
    let (conn, reject) = {
        let mut h = hub.lock().unwrap();
        h.upgrades.push(headers.clone());
        h.authorized.push(ok);
        h.frames.push(Vec::new());
        (h.frames.len() - 1, h.reject.or((!ok).then_some(401)))
    };
    if let Some(status) = reject {
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Refused\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        );
        return;
    }
    let fields: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let accept = dl_ws::check_request("GET", &fields).unwrap();
    let _ = write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream
        .set_read_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    let mut ws = WebSocket::from_raw(stream, Role::Server, dl_ws::Config::default());
    let config = Config::default();
    let hwm = hub.lock().unwrap().hwm;
    let receivers = Channel::ALL.map(|c| {
        if c == Channel::Capture {
            ChannelReceiver::with_hwm(c, hwm)
        } else {
            ChannelReceiver::new(c)
        }
    });
    let mut s =
        Session::from_parts(config, Channel::ALL.map(ChannelSender::new), receivers).unwrap();
    s.connect(now_us());
    let mut seen = 0usize;
    loop {
        while let Some(f) = s.poll_outgoing() {
            if ws.send_binary(&f.encode(&config.limits).unwrap()).is_err() {
                return;
            }
        }
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if e.is_timeout() => continue,
            Err(_) => return,
        };
        let Message::Binary(bytes) = msg else {
            if matches!(msg, Message::Close(_)) {
                return;
            }
            continue;
        };
        let frame = Frame::decode(&bytes, &config.limits).unwrap();
        let mut h = hub.lock().unwrap();
        match s.handle(frame, now_us()) {
            Ok(Event::PeerResumed {
                chan: Channel::Capture,
                last_acked,
                ..
            }) => {
                h.resumed_from.push(last_acked);
            }
            Ok(Event::Data(f)) if f.chan == Channel::Capture => {
                seen += 1;
                h.frames[conn].push(f.seq);
                h.exts.push(f.ext);
                h.payloads
                    .push(String::from_utf8_lossy(&f.payload).into_owned());
                if f.seq <= h.ack_through {
                    apply(&cloud, &f.payload);
                    s.commit(Channel::Capture, f.seq, now_us()).unwrap();
                    h.hwm = f.seq;
                }
                s.grant(Channel::Capture, f.payload.len() as u64, now_us())
                    .unwrap();
                if h.drop_after == Some(seen) {
                    h.drop_after = None;
                    h.ack_through = u64::MAX;
                    while let Some(f) = s.poll_outgoing() {
                        let _ = ws.send_binary(&f.encode(&config.limits).unwrap());
                    }
                    return;
                }
                if h.close_after == Some(seen) {
                    h.close_after = None;
                    s.close(CloseCode::GOING_AWAY, "test", now_us()).unwrap();
                    while let Some(f) = s.poll_outgoing() {
                        let _ = ws.send_binary(&f.encode(&config.limits).unwrap());
                    }
                    return;
                }
            }
            Ok(Event::Duplicate { .. }) => h.duplicates += 1,
            Ok(_) => {}
            Err(e) => h.errors.push(e.name()),
        }
    }
}

struct Fx {
    env: TestEnv,
    cloud: FakeCloud,
    _agent: Agent,
    outbox: Arc<SqliteOutbox>,
    uploader: BatchUploader,
    hub: Arc<Mutex<Hub>>,
}

impl Fx {
    /// A fixture with the session on (`ack_timeout`) or off (`None`).
    fn new(ack_timeout: Option<Duration>) -> Fx {
        let env = TestEnv::new();
        let cloud = FakeCloud::start();
        let agent = agent(&env, &cloud);
        let outbox =
            Arc::new(SqliteOutbox::open(env.paths.outbox_db(), i64::MAX, &env.log).unwrap());
        let hub = Arc::new(Mutex::new(Hub {
            ack_through: u64::MAX,
            ..Hub::default()
        }));
        let (h, c) = (hub.clone(), Arc::downgrade(&cloud.state));
        cloud.with(|s| {
            s.session = Some(Arc::new(move |stream, headers, ok| {
                serve(&h, &c, stream, headers, ok)
            }));
        });
        let client = ack_timeout.map(|ack_timeout| {
            let settings = Settings {
                url: session_url(&cloud.base),
                ack_timeout,
                config: Config::default(),
            };
            let retry = RetryPolicy {
                base_delay: Duration::ZERO,
                max_delay: Duration::ZERO,
                ..env.retry.clone()
            };
            SessionClient::new(
                settings,
                agent.http.clone(),
                agent.tokens.clone(),
                retry,
                &env.log,
            )
        });
        let uploader = BatchUploader::new(
            outbox.clone(),
            agent.http.clone(),
            agent.tokens.clone(),
            &env.log,
            Some(env.time.clone() as SharedClock),
            Some(15),
        )
        .with_session(client);
        Fx {
            env,
            cloud,
            _agent: agent,
            outbox,
            uploader,
            hub,
        }
    }

    fn enqueue(&self, n: usize) {
        let agent_id = self.cloud.agent_id.to_string();
        for _ in 0..n {
            let r = self
                .outbox
                .enqueue(
                    STREAM,
                    |seq| SyncBatch {
                        agent_id: agent_id.clone(),
                        stream: STREAM.into(),
                        seq,
                        mapper_ver: wire_version::MAPPER,
                        table: "Invoice".into(),
                        mode: SyncMode::Delta,
                        rows: vec![SyncRow {
                            key: [("id".to_owned(), Some(seq.to_string()))]
                                .into_iter()
                                .collect(),
                            columns: StrMap::new(),
                            hash: "h".into(),
                            src_ver: seq,
                        }],
                        tombstones: vec![],
                        watermark: None,
                        hops: BatchHops {
                            t_detected: Some(T_DETECTED),
                            t_read: Some(T_READ),
                            t_sent: None,
                        },
                    },
                    true,
                )
                .unwrap();
            assert_eq!(r, EnqueueResult::Queued);
        }
    }

    fn cycle(&mut self) -> UploadCycleResult {
        self.uploader.run_cycle(10, &Ctx::background()).unwrap()
    }

    /// Runs cycles until `done` holds (at most 5 s).
    fn cycle_until(&mut self, what: &str, done: impl Fn(&Fx) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}"
            );
            self.cycle();
        }
    }

    fn depth(&self) -> i64 {
        self.outbox.depth().unwrap()
    }

    fn hub<R>(&self, f: impl FnOnce(&mut Hub) -> R) -> R {
        f(&mut self.hub.lock().unwrap())
    }

    fn posts(&self) -> u32 {
        self.cloud.with(|s| s.batch_posts)
    }

    fn session_logs(&self) -> Vec<String> {
        self.env
            .sink
            .events()
            .into_iter()
            .filter(|e| e.property("SourceContext") == Some(&SESSION_CATEGORY.into()))
            .map(|e| e.render_message())
            .collect()
    }
}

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
    assert!(client_for(&o, &a.http, &a.tokens, &fx.env.retry, &fx.env.log).is_none());
    fx.enqueue(2);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert_eq!(fx.cloud.applied_seqs(), [1, 2]);
    assert_eq!(fx.posts(), 2);
    assert!(fx.hub(|h| h.upgrades.is_empty()));
}
