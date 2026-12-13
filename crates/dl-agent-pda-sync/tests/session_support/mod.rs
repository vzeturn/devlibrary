//! The in-process dl-rt/1 session server for the uploader tests (RT-1318 S5/S6): a real
//! WebSocket upgrade on the fake cloud, a `dl_agent_rt::Session` as the cloud end (its
//! capture high-water mark and refusals kept across connections like the cloud's store),
//! capture frames answered with the POST batch semantics (`outbox_support::ingest`): applied
//! or duplicate frames are committed, a permanent error is refused (`refuse`) and replayed
//! on the next resume, a transient one closes the session.
//!
//! RT-1318 S7: the cloud also sends commands on channel 2 (its sender state kept across
//! connections, so unacknowledged commands go again after a resume) and stores the results
//! the agent sends on channel 3.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dl_agent_pda_sync::config::time::SharedClock;
use dl_agent_pda_sync::contracts::StrMap;
use dl_agent_pda_sync::contracts::wire::{BatchHops, SyncBatch, SyncMode, SyncRow, wire_version};
use dl_agent_pda_sync::outbox::{BatchUploader, EnqueueResult, SqliteOutbox, UploadCycleResult};
use dl_agent_pda_sync::session::{
    CommandSlot, SESSION_CATEGORY, SessionClient, Settings, session_url,
};
use dl_agent_pda_sync::transport::RetryPolicy;
use dl_agent_pda_sync::transport::retry::is_transient;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_rt::{
    Channel, ChannelReceiver, ChannelSender, CloseCode, Config, Event, Ext, Frame, Kind, Outcome,
    Session,
};
use dl_ws::{Message, Role, WebSocket};

use super::outbox_support::{Agent, Cloud, FakeCloud, agent, inflate, ingest};
use super::support::TestEnv;

pub const STREAM: &str = "open_checks";
pub const T_DETECTED: i64 = 1_764_144_000_000_001;
pub const T_READ: i64 = 1_764_144_000_003_000;

/// The cloud end of the session: how it answers and what it saw.
#[derive(Default)]
pub struct Hub {
    /// Answer the upgrade with this status instead of 101.
    pub reject: Option<u16>,
    /// Accept this many upgrades only; later ones are answered 503.
    pub accept_upgrades: Option<usize>,
    /// Answer (and so ack or refuse) capture frames up to this seq only.
    pub ack_through: u64,
    /// Refuse the next capture frames with these HTTP statuses and bodies instead of
    /// applying them.
    pub refuse_next: VecDeque<(u16, String)>,
    /// Drop the TCP connection (no close frame) after this many data frames, then ack all.
    pub drop_after: Option<usize>,
    /// Drop the TCP connection after this many data frames without sending their answers
    /// (stored all the same).
    pub lose_after: Option<usize>,
    /// Send a dl-rt/1 close after this many data frames.
    pub close_after: Option<usize>,
    /// The cloud's committed capture seq, kept across connections.
    pub hwm: u64,
    /// The cloud's stored refusals by capture seq, kept across connections.
    pub refusals: BTreeMap<u64, (u16, String)>,
    /// Refusals sent again before a `resume_ok`.
    pub replayed: Vec<u64>,
    pub upgrades: Vec<Vec<(String, String)>>,
    pub authorized: Vec<bool>,
    /// The `last_acked` of the agent's capture `resume`, per connection.
    pub resumed_from: Vec<u64>,
    /// Capture data seqs received, per connection.
    pub frames: Vec<Vec<u64>>,
    pub exts: Vec<Ext>,
    pub payloads: Vec<String>,
    /// Payload bytes of each capture frame as sent.
    pub wire_bytes: Vec<usize>,
    pub duplicates: u32,
    pub errors: Vec<&'static str>,
    /// RT-1318 S7: command payloads still to send on channel 2, in order.
    pub commands_out: VecDeque<Vec<u8>>,
    /// The cloud's channel-2 sender across connections: highest seq acked, frames unacked.
    pub commands_acked: u64,
    pub commands_unacked: Vec<Frame>,
    /// Drop the TCP connection once this many command frames were sent.
    pub drop_after_commands: Option<usize>,
    /// The `through` of every channel-2 ack, in order.
    pub command_acks: Vec<u64>,
    /// Result payloads read on channel 3, in order (resends included).
    pub results: Vec<String>,
    /// Commit (and so ack) the results of channel 3.
    pub ack_results: bool,
    /// Drop the TCP connection (results unacknowledged) once this many results came.
    pub drop_on_result: Option<usize>,
    /// The cloud's committed results seq, kept across connections.
    pub results_hwm: u64,
    /// Refuse the next result frames with these statuses and bodies instead of storing
    /// them.
    pub refuse_results: VecDeque<(u16, String)>,
}

pub fn now_us() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap()
}

/// What the cloud does with an answered capture frame.
enum Answer {
    Commit,
    Refuse(u16, String),
    Fail,
}

/// Answers capture frame `f` as `POST /sync/v1/batches` answers its body.
fn answer(h: &mut Hub, cloud: &Mutex<Cloud>, f: &Frame) -> Answer {
    if let Some((status, body)) = h.refuse_next.pop_front() {
        return Answer::Refuse(status, body);
    }
    let text = inflate(&f.payload);
    let (status, body) = ingest(&mut cloud.lock().unwrap(), &text, "");
    if (200..300).contains(&status) {
        Answer::Commit
    } else if is_transient(status) {
        Answer::Fail
    } else {
        Answer::Refuse(status, body)
    }
}

/// Queues the commands due on channel 2 as far as the agent's credit lets them, and keeps
/// the channel's sender state for the next connection. False when the connection is to
/// be dropped (`drop_after_commands`).
fn push_commands(h: &mut Hub, s: &mut Session, sent: &mut usize) -> bool {
    while let Some(payload) = h.commands_out.front().cloned() {
        match s.send(Channel::Commands, payload, Ext::NONE, now_us()) {
            Ok(Outcome::Done(_)) => {
                h.commands_out.pop_front();
                *sent += 1;
            }
            _ => break,
        }
    }
    let sender = s.sender(Channel::Commands);
    h.commands_acked = sender.acked();
    h.commands_unacked = sender.unacked().cloned().collect();
    if h.drop_after_commands.is_some_and(|n| *sent >= n) {
        h.drop_after_commands = None;
        return false;
    }
    true
}

fn send_all(s: &mut Session, ws: &mut WebSocket<TcpStream>, config: &Config) -> bool {
    while let Some(f) = s.poll_outgoing() {
        if ws.send_binary(&f.encode(&config.limits).unwrap()).is_err() {
            return false;
        }
    }
    true
}

pub fn serve(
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
        let over = h.accept_upgrades.is_some_and(|n| h.upgrades.len() > n);
        (
            h.frames.len() - 1,
            h.reject.or((!ok).then_some(401)).or(over.then_some(503)),
        )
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
    let (hwm, results_hwm, acked, unacked) = {
        let h = hub.lock().unwrap();
        (
            h.hwm,
            h.results_hwm,
            h.commands_acked,
            h.commands_unacked.clone(),
        )
    };
    let receivers = Channel::ALL.map(|c| match c {
        Channel::Capture => ChannelReceiver::with_hwm(c, hwm),
        Channel::Results => ChannelReceiver::with_hwm(c, results_hwm),
        _ => ChannelReceiver::new(c),
    });
    let senders = Channel::ALL.map(|c| {
        if c == Channel::Commands {
            ChannelSender::restore(c, acked, unacked.clone()).unwrap()
        } else {
            ChannelSender::new(c)
        }
    });
    let mut s = Session::from_parts(config, senders, receivers).unwrap();
    s.connect(now_us());
    let mut seen = 0usize;
    let mut commands_sent = 0usize;
    let mut results_seen = 0usize;
    loop {
        let keep = push_commands(&mut hub.lock().unwrap(), &mut s, &mut commands_sent);
        if !send_all(&mut s, &mut ws, &config) || !keep {
            return;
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
        let len = frame.payload.len() as u64;
        let mut h = hub.lock().unwrap();
        // Refusals the agent may not have seen go again before the resume_ok.
        if frame.kind == Kind::Resume && frame.chan == Channel::Capture {
            let committed = s.receiver(Channel::Capture).committed();
            let due: Vec<(u64, (u16, String))> = h
                .refusals
                .range(frame.seq + 1..=committed)
                .map(|(k, v)| (*k, v.clone()))
                .collect();
            for (seq, (status, body)) in due {
                s.replay_refusal(Channel::Capture, seq, status, &body, now_us())
                    .unwrap();
                h.replayed.push(seq);
            }
        }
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
                h.wire_bytes.push(f.payload.len());
                h.payloads.push(inflate(&f.payload));
                if f.seq <= h.ack_through {
                    match answer(&mut h, &cloud, &f) {
                        Answer::Commit => {
                            s.commit(Channel::Capture, f.seq, now_us()).unwrap();
                            h.hwm = f.seq;
                        }
                        Answer::Refuse(status, body) => {
                            s.refuse(Channel::Capture, f.seq, status, &body, now_us())
                                .unwrap();
                            h.refusals.insert(f.seq, (status, body));
                            h.hwm = f.seq;
                        }
                        Answer::Fail => {
                            s.close(CloseCode::INTERNAL, "store failed", now_us())
                                .unwrap();
                            send_all(&mut s, &mut ws, &config);
                            return;
                        }
                    }
                }
                s.grant(Channel::Capture, f.payload.len() as u64, now_us())
                    .unwrap();
                if h.lose_after == Some(seen) {
                    h.lose_after = None;
                    return;
                }
                if h.drop_after == Some(seen) {
                    h.drop_after = None;
                    h.ack_through = u64::MAX;
                    send_all(&mut s, &mut ws, &config);
                    return;
                }
                if h.close_after == Some(seen) {
                    h.close_after = None;
                    s.close(CloseCode::GOING_AWAY, "test", now_us()).unwrap();
                    send_all(&mut s, &mut ws, &config);
                    return;
                }
            }
            Ok(Event::Acked {
                chan: Channel::Commands,
                through,
                ..
            }) => h.command_acks.push(through),
            Ok(Event::Data(f)) if f.chan == Channel::Results => {
                results_seen += 1;
                h.results.push(inflate(&f.payload));
                if h.drop_on_result == Some(results_seen) {
                    h.drop_on_result = None;
                    return;
                }
                if let Some((status, body)) = h.refuse_results.pop_front() {
                    s.refuse(Channel::Results, f.seq, status, &body, now_us())
                        .unwrap();
                    h.results_hwm = f.seq;
                } else if h.ack_results {
                    s.commit(Channel::Results, f.seq, now_us()).unwrap();
                    h.results_hwm = f.seq;
                }
                s.grant(Channel::Results, len, now_us()).unwrap();
            }
            Ok(Event::Duplicate {
                chan: Channel::Results,
                ..
            }) => s.grant(Channel::Results, len, now_us()).unwrap(),
            Ok(Event::Duplicate { .. }) => h.duplicates += 1,
            Ok(_) => {}
            Err(e) => h.errors.push(e.name()),
        }
    }
}

/// A batch of `table` for the stream.
pub fn batch(agent_id: &str, table: &str, seq: i64) -> SyncBatch {
    SyncBatch {
        agent_id: agent_id.to_owned(),
        stream: STREAM.into(),
        seq,
        mapper_ver: wire_version::MAPPER,
        table: table.into(),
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
            t_seen: None,
            t_detected: Some(T_DETECTED),
            t_read: Some(T_READ),
            t_sent: None,
        },
    }
}

pub struct Fx {
    pub env: TestEnv,
    pub cloud: FakeCloud,
    pub agent: Agent,
    pub outbox: Arc<SqliteOutbox>,
    /// `None` once a test moved it into an `UploaderService`.
    pub uploader: Option<BatchUploader>,
    pub hub: Arc<Mutex<Hub>>,
}

impl Fx {
    /// A fixture with the session on (`ack_timeout`) or off (`None`).
    pub fn new(ack_timeout: Option<Duration>) -> Fx {
        Fx::build(ack_timeout, None, None)
    }

    /// A session fixture whose client takes commands on the session (RT-1318 S7) from the
    /// command channel put in `slot`.
    pub fn with_commands(ack_timeout: Duration, slot: CommandSlot) -> Fx {
        Fx::build(Some(ack_timeout), Some(slot), None)
    }

    /// As [`Fx::with_commands`], the agent granting `credit` bytes per channel
    /// (`Agent:Session:InitialCreditBytes`).
    pub fn with_commands_credit(ack_timeout: Duration, slot: CommandSlot, credit: u64) -> Fx {
        Fx::build(Some(ack_timeout), Some(slot), Some(credit))
    }

    fn build(ack_timeout: Option<Duration>, slot: Option<CommandSlot>, credit: Option<u64>) -> Fx {
        let env = TestEnv::new();
        let cloud = FakeCloud::start();
        let agent = agent(&env, &cloud);
        let outbox =
            Arc::new(SqliteOutbox::open(env.paths.outbox_db(), i64::MAX, &env.log).unwrap());
        let hub = Arc::new(Mutex::new(Hub {
            ack_through: u64::MAX,
            ack_results: true,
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
                config: match credit {
                    Some(c) => Config {
                        initial_credit: [c; 5],
                        ..Config::default()
                    },
                    None => Config::default(),
                },
            };
            let retry = RetryPolicy {
                base_delay: Duration::ZERO,
                max_delay: Duration::ZERO,
                ..env.retry.clone()
            };
            let client = SessionClient::new(
                settings,
                agent.http.clone(),
                agent.tokens.clone(),
                retry,
                &env.log,
            );
            match slot {
                Some(slot) => client.with_commands(slot),
                None => client,
            }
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
            agent,
            outbox,
            uploader: Some(uploader),
            hub,
        }
    }

    pub fn agent_id(&self) -> String {
        self.cloud.agent_id.to_string()
    }

    /// Queues one batch per table name, in order.
    pub fn enqueue_tables(&self, tables: &[&str]) {
        let agent_id = self.agent_id();
        for table in tables {
            let r = self
                .outbox
                .enqueue(STREAM, |seq| batch(&agent_id, table, seq), true)
                .unwrap();
            assert_eq!(r, EnqueueResult::Queued);
        }
    }

    pub fn enqueue(&self, n: usize) {
        self.enqueue_tables(&vec!["Invoice"; n]);
    }

    /// Deletes the oldest queued batch, as if the cloud had lost it: the queue then starts
    /// past the seq the cloud expects.
    pub fn lose_oldest(&self) {
        let first = self.outbox.peek(1, &[] as &[&str]).unwrap();
        self.outbox.ack(first[0].id).unwrap();
    }

    pub fn cycle(&mut self) -> UploadCycleResult {
        self.uploader
            .as_mut()
            .expect("uploader")
            .run_cycle(10, &Ctx::background())
            .unwrap()
    }

    /// Runs cycles until `done` holds (at most 5 s).
    pub fn cycle_until(&mut self, what: &str, done: impl Fn(&Fx) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}"
            );
            self.cycle();
        }
    }

    pub fn depth(&self) -> i64 {
        self.outbox.depth().unwrap()
    }

    pub fn hub<R>(&self, f: impl FnOnce(&mut Hub) -> R) -> R {
        f(&mut self.hub.lock().unwrap())
    }

    pub fn posts(&self) -> u32 {
        self.cloud.with(|s| s.batch_posts)
    }

    /// The tables of the batches the cloud applied, in order.
    pub fn applied_tables(&self) -> Vec<String> {
        self.cloud
            .with(|s| s.applied.iter().map(|b| b.table.clone()).collect())
    }

    /// Rendered log lines of `category`.
    pub fn logs(&self, category: &str) -> Vec<String> {
        self.env
            .sink
            .events()
            .into_iter()
            .filter(|e| e.property("SourceContext") == Some(&category.into()))
            .map(|e| e.render_message())
            .collect()
    }

    /// Every rendered log line.
    pub fn all_logs(&self) -> Vec<String> {
        self.env
            .sink
            .events()
            .into_iter()
            .map(|e| e.render_message())
            .collect()
    }

    pub fn session_logs(&self) -> Vec<String> {
        self.logs(SESSION_CATEGORY)
    }
}
