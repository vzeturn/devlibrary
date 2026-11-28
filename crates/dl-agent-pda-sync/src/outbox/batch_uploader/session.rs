//! Capture over the dl-rt/1 session (RT-1318 S5). With a [`SessionClient`] the uploader
//! sends each queued batch's POST body (same JSON, `t_sent` stamped) as a capture data
//! frame and deletes the outbox row only when the cloud's cumulative ack covers the frame,
//! exactly as a 2xx POST does. While the session is down, refused or silent past the ack
//! timeout the cycle posts instead ([`BatchUploader::drain`]); frames still unacknowledged
//! are sent again on the next resume and the cloud dedups them by stream seq and batch id.
//!
//! A stream never mixes paths while it has frames in flight: a batch too large for a frame
//! is posted only once its stream's earlier frames are acknowledged.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use dl_agent_rt::Ext;
use dl_json::Value as Json;

use super::{BatchUploader, UploadCycleResult, parse_body, table_of};
use crate::contracts::wire::{sync_streams, with_t_sent};
use crate::outbox::batches::OutboxItem;
use crate::outbox::error::UploadError;
use crate::reporting::Value;
use crate::session::{Down, Sent, SessionClient};
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

/// How long a cycle with frames in flight waits for the cloud's acks before it returns.
pub(super) const ACK_WAIT: Duration = Duration::from_millis(50);

/// A batch sent as a frame and not acknowledged yet.
struct Inflight {
    item: OutboxItem,
    sent: Instant,
}

/// The session and the batches in flight on it, by capture seq.
pub(super) struct SessionLane {
    client: SessionClient,
    inflight: BTreeMap<u64, Inflight>,
}

impl SessionLane {
    pub(super) fn new(client: SessionClient) -> SessionLane {
        SessionLane {
            client,
            inflight: BTreeMap::new(),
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
    /// The session part of a cycle (see the module docs); `skip` are the parked streams
    /// and grows by the streams in flight when the result is [`Lane::PostToo`].
    pub(super) fn session_cycle(
        &mut self,
        max_batches: i32,
        skip: &mut Vec<String>,
        ctx: &Ctx,
    ) -> Result<Lane, UploadError> {
        let Some(mut lane) = self.session.take() else {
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
        if !lane.client.connect(ctx) {
            return Ok(Lane::Post);
        }
        let mut progressed = match lane.client.pump(Duration::ZERO) {
            Ok(p) => p,
            Err(down) => return self.lane_down(lane, &down),
        };
        progressed |= self.settle(lane)?;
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
            if sending.contains(&item.id) || too_large.contains(&item.stream) {
                continue;
            }
            // RT-1318: the batch is handed to the transport now (`t_sent`), the same body
            // a POST carries; the detect and read stamps also ride in the frame header.
            let body = with_t_sent(&item.payload, hop_clock::now_field()).into_owned();
            match lane.client.send_capture(body, hop_ext(&item.payload)) {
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
                Err(down) => return self.lane_down(lane, &down),
            }
        }
        if !lane.inflight.is_empty() || held {
            match lane.client.pump(ACK_WAIT) {
                Ok(p) => progressed |= p,
                Err(down) => return self.lane_down(lane, &down),
            }
            progressed |= self.settle(lane)?;
            if lane.client.stalled() {
                let down = lane.client.give_up();
                return self.lane_down(lane, &down);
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

    /// Deletes the rows of every frame the cloud's cumulative ack covers, as a 2xx POST
    /// does; true when any was settled.
    fn settle(&mut self, lane: &mut SessionLane) -> Result<bool, UploadError> {
        let acked = lane.client.acked();
        let mut settled = false;
        while let Some(entry) = lane.inflight.first_entry() {
            if *entry.key() > acked {
                break;
            }
            let seq = *entry.key();
            let f = entry.remove();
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
            settled = true;
        }
        Ok(settled)
    }

    /// The link is down: the cycle posts. Acks read before it went down still settle;
    /// frames still in flight stay so their acks after the next resume settle them, unless
    /// the channel was re-based and they are gone.
    fn lane_down(&mut self, lane: &mut SessionLane, down: &Down) -> Result<Lane, UploadError> {
        if down.reset {
            lane.inflight.clear();
        }
        self.settle(lane)?;
        Ok(Lane::Post)
    }
}
