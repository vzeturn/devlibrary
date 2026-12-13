//! Capture over the dl-rt/1 session (RT-1318 S5). With a [`SessionClient`] the uploader
//! sends each queued batch's POST body (same JSON, `t_sent` stamped) as a capture data
//! frame and deletes the outbox row only when the cloud's cumulative ack covers the frame,
//! exactly as a 2xx POST does. While the session is down, refused or silent past the ack
//! timeout the cycle posts instead ([`BatchUploader::drain`]); frames still unacknowledged
//! are sent again on the next resume and the cloud dedups them by stream seq and batch id.
//!
//! A stream never mixes paths while it has frames in flight: a batch too large for a frame
//! is posted only once its stream's earlier frames are acknowledged.
//!
//! RT-1318 S6: a frame the cloud refuses for good comes back as a dl-rt/1 `refuse` with the
//! HTTP status and error body its POST would get; its row is settled by the same
//! [`BatchUploader::answer`] (quarantined, parked or renumbered), so the session stays up
//! and the channel moves past the frame. A stream renumbered while frames of it are in
//! flight leaves those frames with stale seqs: while the link is up the cloud answers them
//! in order before anything sent later (they come back refused and are dropped here), and
//! once the link is down they are forgotten so a resume never sends them again.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use dl_agent_rt::Ext;
use dl_json::Value as Json;

use super::{BatchUploader, Outcome, UploadCycleResult, parse_body, table_of};
use crate::contracts::wire::{sync_streams, with_t_sent};
use crate::outbox::batches::OutboxItem;
use crate::outbox::error::UploadError;
use crate::reporting::Value;
use crate::session::{Down, Sent, SessionClient};
use crate::transport::SyncResponse;
use crate::transport::compress::gzip_if_large;
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

/// How long a cycle with frames in flight waits for the cloud's acks before it returns.
pub(super) const ACK_WAIT: Duration = Duration::from_millis(50);

/// The idle wait reads the session in slices this long (RT-1318 S7) ...
const LISTEN_SLICE: Duration = Duration::from_millis(20);

/// ... and this long while session commands run, so their results go up at once.
const BUSY_LISTEN_SLICE: Duration = Duration::from_millis(5);

/// A batch sent as a frame and not acknowledged yet.
struct Inflight {
    item: OutboxItem,
    sent: Instant,
}

/// The session and the batches in flight on it, by capture seq.
pub(super) struct SessionLane {
    client: SessionClient,
    inflight: BTreeMap<u64, Inflight>,
    /// The link went down during an idle wait: the next cycle settles it.
    down: Option<Down>,
}

impl SessionLane {
    pub(super) fn new(client: SessionClient) -> SessionLane {
        SessionLane {
            client,
            inflight: BTreeMap::new(),
            down: None,
        }
    }
}

/// What the session part of a cycle leaves to the POST path.
pub(super) enum Lane {
    /// The session handled the cycle.
    Done(UploadCycleResult),
    /// The session is off or down: post as before.
    Post,
    /// Post too, but not the streams that have frames in flight (a batch too large for a
    /// frame waits for its stream); `.0` is what the session part did.
    PostToo(UploadCycleResult),
}

/// What settling the acknowledged and refused frames did.
#[derive(Default)]
struct Settled {
    /// A row was deleted or settled.
    progressed: bool,
    /// A refusal's answer backs the cycle off (`Outcome::Retry`).
    retry: bool,
    /// A refusal renumbered a stream: what the cycle peeked carries stale seqs.
    repeek: bool,
}

impl Settled {
    /// How the cycle ends here, if it does: as [`BatchUploader::drain`] ends on the same
    /// outcomes.
    fn stop(&self, progressed: bool) -> Option<UploadCycleResult> {
        if self.retry {
            Some(if progressed {
                UploadCycleResult::Progress
            } else {
                UploadCycleResult::Blocked
            })
        } else if self.repeek {
            Some(UploadCycleResult::Progress)
        } else {
            None
        }
    }
}

/// A positive whole number field of the batch JSON (epoch µs).
fn micros(root: &Json, name: &str) -> Option<u64> {
    let Json::Object(m) = root else { return None };
    m.iter()
        .rev()
        .find(|(k, _)| k.as_str() == name)
        .and_then(|(_, v)| match v {
            Json::Number(n) => n.to_string().parse::<u64>().ok(),
            _ => None,
        })
        .filter(|&v| v > 0)
}

/// The hop stamps of a batch as frame extension entries (`t_sent` is the frame's own).
pub(super) fn hop_ext(payload: &[u8]) -> Ext {
    let Some(root) = parse_body(payload) else {
        return Ext::NONE;
    };
    Ext {
        t_detected_us: micros(&root, "t_detected"),
        t_read_us: micros(&root, "t_read"),
    }
}

impl BatchUploader {
    /// True when the idle wait should read the session (RT-1318 S7): it takes commands and
    /// is up.
    pub fn listens(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|l| l.down.is_none() && l.client.commands_on() && l.client.is_up())
    }

    /// The idle wait of up to `idle` while the session takes commands: reads the session in
    /// short slices (commands run, results go up, chan 2 is acknowledged) and asks `woken`
    /// for no wait between them. True when `woken` was; the rest of the wait goes to
    /// `woken` once the session is down.
    pub fn listen(&mut self, idle: Duration, woken: &dyn Fn(Duration) -> bool, ctx: &Ctx) -> bool {
        let until = Instant::now() + idle;
        let Some(lane) = self.session.as_mut() else {
            return woken(idle);
        };
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || ctx.is_done() {
                return false;
            }
            if lane.down.is_some() || !lane.client.is_up() {
                return woken(left);
            }
            let slice = if lane.client.commands_busy() {
                BUSY_LISTEN_SLICE
            } else {
                LISTEN_SLICE
            };
            if let Err(down) = lane.client.pump(slice.min(left)) {
                lane.down = Some(down);
            }
            if woken(Duration::ZERO) {
                return true;
            }
        }
    }

    /// The session part of a cycle (see the module docs); `skip` are the parked streams
    /// and grows by the streams in flight when the result is [`Lane::PostToo`].
    pub(super) fn session_cycle(
        &mut self,
        max_batches: i32,
        skip: &mut Vec<String>,
        ctx: &Ctx,
    ) -> Result<Lane, UploadError> {
        let Some(mut lane) = self.session.take() else {
            self.renumbered.clear();
            return Ok(Lane::Post);
        };
        let result = self.lane_cycle(&mut lane, max_batches, skip, ctx);
        self.session = Some(lane);
        result
    }

    fn lane_cycle(
        &mut self,
        lane: &mut SessionLane,
        max_batches: i32,
        skip: &mut Vec<String>,
        ctx: &Ctx,
    ) -> Result<Lane, UploadError> {
        if let Some(down) = lane.down.take() {
            return self.lane_down(lane, &down, skip, ctx);
        }
        self.drop_stale(lane);
        if !lane.client.connect(ctx) {
            return Ok(Lane::Post);
        }
        let mut progressed = match lane.client.pump(Duration::ZERO) {
            Ok(p) => p,
            Err(down) => return self.lane_down(lane, &down, skip, ctx),
        };
        let settled = self.settle(lane, skip, ctx)?;
        progressed |= settled.progressed;
        if let Some(result) = settled.stop(progressed) {
            return Ok(Lane::Done(result));
        }
        let in_flight = i32::try_from(lane.inflight.len()).unwrap_or(i32::MAX);
        let items = self.outbox.peek_live_first(
            max_batches.saturating_add(in_flight),
            skip,
            &[sync_streams::OPEN],
        )?;
        let sending: HashSet<i64> = lane.inflight.values().map(|f| f.item.id).collect();
        let mut too_large: Vec<String> = Vec::new();
        let mut held = false;
        for item in items {
            if held {
                break;
            }
            // A stream with stale frames in flight waits until the cloud has answered them.
            if sending.contains(&item.id)
                || too_large.contains(&item.stream)
                || self.renumbered.contains(&item.stream)
            {
                continue;
            }
            // RT-1318: the batch is handed to the transport now (`t_sent`), the same body
            // a POST carries (gzip when large); the detect and read stamps also ride in
            // the frame header.
            let body = with_t_sent(&item.payload, hop_clock::now_field());
            let (body, _) = gzip_if_large(&body, self.gzip_min_bytes);
            match lane
                .client
                .send_capture(body.into_owned(), hop_ext(&item.payload))
            {
                Ok(Sent::Frame(seq)) => {
                    self.outbox.mark_attempt(item.id)?;
                    lane.inflight.insert(
                        seq,
                        Inflight {
                            item,
                            sent: Instant::now(),
                        },
                    );
                    progressed = true;
                }
                Ok(Sent::Wait) => held = true,
                Ok(Sent::TooLarge) => {
                    self.log.warn(
                        "Batch {Stream}#{Seq} ({Bytes} bytes) does not fit a session frame; it goes by POST",
                        &[
                            Value::from(&item.stream),
                            Value::from(item.seq),
                            Value::from(item.payload.len()),
                        ],
                    );
                    too_large.push(item.stream);
                }
                Err(down) => return self.lane_down(lane, &down, skip, ctx),
            }
        }
        if !lane.inflight.is_empty() || held {
            match lane.client.pump(ACK_WAIT) {
                Ok(p) => progressed |= p,
                Err(down) => return self.lane_down(lane, &down, skip, ctx),
            }
            let settled = self.settle(lane, skip, ctx)?;
            progressed |= settled.progressed;
            if lane.client.stalled() {
                let down = lane.client.give_up();
                return self.lane_down(lane, &down, skip, ctx);
            }
            if let Some(result) = settled.stop(progressed) {
                return Ok(Lane::Done(result));
            }
        }
        let busy = progressed || held || !lane.inflight.is_empty();
        let result = if busy {
            UploadCycleResult::Progress
        } else {
            UploadCycleResult::Idle
        };
        let streams_in_flight: Vec<String> = lane
            .inflight
            .values()
            .map(|f| f.item.stream.clone())
            .collect();
        if too_large.iter().any(|s| !streams_in_flight.contains(s)) {
            skip.extend(streams_in_flight);
            return Ok(Lane::PostToo(result));
        }
        Ok(Lane::Done(result))
    }

    /// Settles every frame the cloud's cumulative ack or refusal covers: an acknowledged
    /// frame's row is deleted as a 2xx POST does; a refused frame's row gets the answer the
    /// same refusal gets over POST (RT-1318 S6). `skip` grows by the streams a refusal parks;
    /// a refusal for a stream already in it is left alone, as POST would not have sent it.
    fn settle(
        &mut self,
        lane: &mut SessionLane,
        skip: &mut Vec<String>,
        ctx: &Ctx,
    ) -> Result<Settled, UploadError> {
        let acked = lane.client.acked();
        let mut out = Settled::default();
        while let Some(entry) = lane.inflight.first_entry() {
            if *entry.key() > acked {
                break;
            }
            let seq = *entry.key();
            let f = entry.remove();
            if let Some(refusal) = lane.client.take_refusal(seq) {
                // POST sends no later batch of a parked stream: these rows stay queued and
                // go again once the stream is unparked.
                if skip.contains(&f.item.stream) {
                    self.log.debug(
                        "Refusal of session frame {Frame} (HTTP {Status}) left for later: stream {Stream} is parked",
                        &[
                            Value::from(seq),
                            Value::from(i32::from(refusal.status)),
                            Value::from(&f.item.stream),
                        ],
                    );
                    continue;
                }
                let resp = SyncResponse {
                    status: refusal.status,
                    body: refusal.body.into_bytes(),
                    reused: true,
                };
                match self.refusal(&f, seq, &resp, ctx)? {
                    Some(Outcome::Done) => out.progressed = true,
                    Some(Outcome::Parked) => skip.push(f.item.stream.clone()),
                    Some(Outcome::Retry) => out.retry = true,
                    Some(Outcome::Repeek) => out.repeek = true,
                    // A stale frame answered: its stream may send again.
                    None => out.progressed = true,
                }
                continue;
            }
            if f.item.stream == sync_streams::OPEN {
                self.log.info(
                    "Batch {Stream}#{Seq} of {Table} acknowledged over the session as frame {Frame}, {AckMs} ms after it was sent",
                    &[
                        Value::from(&f.item.stream),
                        Value::from(f.item.seq),
                        Value::from(table_of(&f.item.payload).unwrap_or_else(|| "?".to_owned())),
                        Value::from(seq),
                        Value::from(i64::try_from(f.sent.elapsed().as_millis()).unwrap_or(i64::MAX)),
                    ],
                );
            }
            self.outbox.ack(f.item.id)?;
            self.parent_arrived(&f.item.stream);
            out.progressed = true;
        }
        lane.client.forget_refusals_through(acked);
        Ok(out)
    }

    /// A refused frame's batch, answered as its POST would be; `None` when the row is no
    /// longer the one the frame carried (settled, quarantined or renumbered since).
    fn refusal(
        &mut self,
        f: &Inflight,
        seq: u64,
        resp: &SyncResponse,
        ctx: &Ctx,
    ) -> Result<Option<Outcome>, UploadError> {
        let item = &f.item;
        if !self.outbox.is_live(item.id, item.seq)? {
            self.log.debug(
                "Refusal of session frame {Frame} (HTTP {Status}) ignored: batch {Stream}#{Seq} was settled or renumbered since",
                &[
                    Value::from(seq),
                    Value::from(i32::from(resp.status)),
                    Value::from(&item.stream),
                    Value::from(item.seq),
                ],
            );
            return Ok(None);
        }
        self.log.warn(
            "Batch {Stream}#{Seq} of {Table} refused over the session as frame {Frame} (HTTP {Status}); settled as that POST answer",
            &[
                Value::from(&item.stream),
                Value::from(item.seq),
                Value::from(table_of(&item.payload).unwrap_or_else(|| "?".to_owned())),
                Value::from(seq),
                Value::from(i32::from(resp.status)),
            ],
        );
        self.answer(item, resp, f.sent.elapsed(), ctx).map(Some)
    }

    /// Forgets the frames in flight once a stream renumbered while they were sent can no
    /// longer have them answered on the link they went out on (see the module docs); while
    /// the link is up the stream only waits for their answers.
    fn drop_stale(&mut self, lane: &mut SessionLane) {
        let in_flight = |s: &String| lane.inflight.values().any(|f| &f.item.stream == s);
        self.renumbered.retain(in_flight);
        if self.renumbered.is_empty() || lane.client.is_up() {
            return;
        }
        let streams = std::mem::take(&mut self.renumbered).join(", ");
        let dropped = lane.client.forget_unacked();
        lane.inflight.clear();
        self.log.warn(
            "Stream {Streams} was renumbered with session frames in flight: {Frames} unacknowledged capture frames dropped, their batches are sent again from the outbox",
            &[Value::from(streams), Value::from(dropped)],
        );
    }

    /// The link is down: the cycle posts. Acks read before it went down still settle;
    /// frames still in flight stay so their acks after the next resume settle them, unless
    /// the channel was re-based and they are gone.
    fn lane_down(
        &mut self,
        lane: &mut SessionLane,
        down: &Down,
        skip: &mut Vec<String>,
        ctx: &Ctx,
    ) -> Result<Lane, UploadError> {
        if down.reset {
            lane.inflight.clear();
        }
        self.settle(lane, skip, ctx)?;
        self.drop_stale(lane);
        Ok(Lane::Post)
    }
}
