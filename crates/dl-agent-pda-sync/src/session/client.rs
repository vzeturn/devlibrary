//! The agent end of the dl-rt/1 session (RT-1318 S5, ADR 0011 D3): one long-lived socket
//! to `GET /sync/v1/session` driving a [`dl_agent_rt::Session`]. The client is pure
//! I/O around that state machine: it connects (with the repo's [`RetryPolicy`] backoff),
//! writes queued frames, reads and handles incoming ones (resume, credit, acks, ping/pong,
//! close) and reports a dead link as [`Down`]. It runs on the uploader thread and blocks no
//! longer than the wait the caller passes; only session commands (RT-1318 S7,
//! [`super::commands`]) run on a pool thread of their own.
//!
//! Frames are kept in memory only. After a restart the cloud's `resume_ok` names a
//! high-water mark above anything this process sent ([`RtError::ResumeAhead`]): the
//! client adopts it (the channel continues after it) and reconnects. That is safe because
//! an outbox row is only deleted on an ack of a frame this process sent, so every batch
//! the cloud has not acknowledged is still queued and goes again (the cloud dedups by
//! stream seq and batch id).
//!
//! RT-1318 S6: a frame the cloud refuses for good (the HTTP status and error body its POST
//! would answer) is kept as a [`Refusal`] until the uploader settles its batch exactly as
//! that POST answer would.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_agent_rt::{
    Channel, ChannelReceiver, ChannelSender, CloseCode, Config, Error as RtError, Event, Ext,
    Frame, Outcome, Session, SessionState,
};

use super::commands::{CAPS_COMMANDS, CommandSlot, SessionCommands};
use super::link::{LinkError, WsLink};
use crate::reporting::{Exception, Level, Logger, Value};
use crate::transport::{RetryPolicy, SyncHttpClient, TokenProvider};
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

/// `MM.PdaOrder.SyncAgent.Session.SessionClient`: the log category.
pub const SESSION_CATEGORY: &str = "MM.PdaOrder.SyncAgent.Session.SessionClient";

/// A dl-rt/1 ping goes out when the link was quiet this long.
pub const PING_EVERY: Duration = Duration::from_secs(20);

/// After one frame is read, further frames already buffered are read with this wait.
const DRAIN_WAIT: Duration = Duration::from_millis(1);

/// What the client needs besides its collaborators.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `ws(s)://<cloud>/sync/v1/session`.
    pub url: String,
    /// How long a frame, a resume or a send held back for credit may wait for the cloud.
    pub ack_timeout: Duration,
    /// Codec limits and the credit granted to the cloud per channel.
    pub config: Config,
}

/// What [`SessionClient::send_capture`] did with a payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// Queued and written as capture frame `seq`.
    Frame(u64),
    /// Held back (resume pending, resend in progress or not enough credit): try later.
    Wait,
    /// Larger than a frame can ever carry: send it another way.
    TooLarge,
}

/// A capture frame the cloud refused for good (dl-rt/1 `refuse`): the HTTP status and
/// error body the same batch gets from `POST /sync/v1/batches`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The HTTP status of the refusal (4xx).
    pub status: u16,
    /// The POST error body (JSON).
    pub body: String,
}

/// The link went down; the caller falls back to POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Down {
    /// Why, for the log.
    pub why: String,
    /// The capture frames not acknowledged yet were dropped (the channel was re-based on
    /// the cloud's high-water mark): their batches are no longer in flight.
    pub reset: bool,
}

impl std::fmt::Display for Down {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

fn now_us() -> u64 {
    u64::try_from(hop_clock::now_micros()).unwrap_or(0)
}

/// The close code that answers a protocol error of the cloud.
fn close_code_for(e: &RtError) -> CloseCode {
    match e {
        RtError::Oversize { .. } => CloseCode::TOO_LARGE,
        RtError::CreditExceeded { .. } => CloseCode::CREDIT_EXCEEDED,
        RtError::ResumeAhead { .. }
        | RtError::ResumeBehind { .. }
        | RtError::ResumeConflict { .. } => CloseCode::RESUME_CONFLICT,
        _ => CloseCode::PROTOCOL_ERROR,
    }
}

/// The session client (see the module docs).
pub struct SessionClient {
    http: Arc<SyncHttpClient>,
    tokens: Arc<TokenProvider>,
    retry: RetryPolicy,
    log: Logger,
    settings: Settings,
    session: Session,
    link: Option<WsLink>,
    failures: u32,
    retry_at: Option<Instant>,
    last_ping: Instant,
    progress_at: Instant,
    held: bool,
    /// Refused capture frames not settled by the uploader yet, by seq.
    refusals: BTreeMap<u64, Refusal>,
    /// Commands on chan 2 and results on chan 3 (`Agent:Session:Commands`).
    commands: Option<SessionCommands>,
}

impl std::fmt::Debug for SessionClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionClient")
            .field("url", &self.settings.url)
            .field("up", &self.link.is_some())
            .finish_non_exhaustive()
    }
}

impl SessionClient {
    /// A client that has not connected yet.
    pub fn new(
        settings: Settings,
        http: Arc<SyncHttpClient>,
        tokens: Arc<TokenProvider>,
        retry: RetryPolicy,
        log: &Logger,
    ) -> SessionClient {
        let now = Instant::now();
        SessionClient {
            http,
            tokens,
            retry,
            log: log.for_category(SESSION_CATEGORY),
            session: Session::new(settings.config),
            settings,
            link: None,
            failures: 0,
            retry_at: None,
            last_ping: now,
            progress_at: now,
            held: false,
            refusals: BTreeMap::new(),
            commands: None,
        }
    }

    /// The client that also takes commands (RT-1318 S7) from the channel in `slot`.
    #[must_use]
    pub fn with_commands(mut self, slot: CommandSlot) -> SessionClient {
        self.commands = Some(SessionCommands::new(slot, &self.log));
        self
    }

    /// True when commands go on the session (on, and the command channel is there).
    pub fn commands_on(&self) -> bool {
        self.commands.as_ref().is_some_and(SessionCommands::ready)
    }

    /// Session commands are queued or running, or results wait to be written.
    pub fn commands_busy(&self) -> bool {
        self.commands.as_ref().is_some_and(SessionCommands::busy)
    }

    /// True while the socket is open.
    pub fn is_up(&self) -> bool {
        self.link.is_some()
    }

    /// Highest capture seq the cloud acknowledged.
    pub fn acked(&self) -> u64 {
        self.session.sender(Channel::Capture).acked()
    }

    /// Capture frames sent and not acknowledged yet.
    pub fn in_flight(&self) -> usize {
        self.session.sender(Channel::Capture).unacked().len()
    }

    /// The cloud's refusal of capture frame `seq`, taken (frames up to [`Self::acked`] that
    /// have none were acknowledged).
    pub fn take_refusal(&mut self, seq: u64) -> Option<Refusal> {
        self.refusals.remove(&seq)
    }

    /// Drops the refusals up to `seq` nobody took (their batches left the uploader's hands).
    pub fn forget_refusals_through(&mut self, seq: u64) {
        self.refusals.retain(|s, _| *s > seq);
    }

    /// Drops every capture frame sent and not acknowledged yet, so none is ever sent again
    /// (RT-1318 S6: their batches were renumbered and the frames carry stale stream seqs);
    /// returns how many. The link is dropped when it is up; the next connect resumes after
    /// the last ack and the cloud's high-water mark is adopted if it got some of them.
    pub fn forget_unacked(&mut self) -> usize {
        let dropped = self.in_flight();
        if self.link.is_some() {
            self.fail(format!("dropping {dropped} stale capture frames"), true);
        }
        let acked = self.acked();
        self.session = match self.rebuilt(Channel::Capture, acked) {
            Ok(session) => session,
            Err(e) => {
                // A fresh session resumes from 0 and adopts the cloud's mark: never a resend.
                self.log.warn(
                    "Session state not rebuilt after seq {Acked} ({Error}); starting the channel afresh",
                    &[Value::from(acked), Value::from(e.name())],
                );
                Session::new(self.settings.config)
            }
        };
        self.refusals.clear();
        self.held = false;
        dropped
    }

    /// Opens the socket when it is down and the backoff has passed; true when it is up.
    /// A failed attempt is logged and backs off; it is not an error of the caller.
    pub fn connect(&mut self, ctx: &Ctx) -> bool {
        if self.link.is_some() {
            return true;
        }
        // Answers finished while the link was down go by HTTP; chan 2 still moves on.
        if let Err(why) = self.drive_commands() {
            self.log
                .warn("Session commands: {Error}", &[Value::from(why)]);
        }
        if self.retry_at.is_some_and(|at| Instant::now() < at) || ctx.is_done() {
            return false;
        }
        let caps = self.commands_on().then_some(CAPS_COMMANDS);
        match WsLink::open(&self.http, &self.tokens, &self.settings.url, caps, ctx) {
            Ok(link) => {
                self.link = Some(link);
                self.session.connect(now_us());
                if let Some(c) = self.commands.as_mut().filter(|c| c.ready()) {
                    c.connected(ctx);
                }
                let now = Instant::now();
                self.last_ping = now;
                self.progress_at = now;
                self.held = false;
                self.log.info(
                    "Session connected to {Url}; resuming capture after seq {Acked}",
                    &[Value::from(&self.settings.url), Value::from(self.acked())],
                );
                match self.flush() {
                    Ok(()) => true,
                    Err(why) => {
                        self.fail(why, false);
                        false
                    }
                }
            }
            Err(e) => {
                self.back_off();
                // The first failure is a warning; repeats (404 until the cloud has the
                // route) are debug so the log does not fill up.
                let level = if self.failures == 1 {
                    Level::Warning
                } else {
                    Level::Debug
                };
                self.log.write(
                    level,
                    Some(Exception::new("SessionConnect", e.to_string())),
                    "Session connect failed ({Failures} in a row); batches go by POST",
                    &[Value::from(i64::from(self.failures))],
                );
                false
            }
        }
    }

    /// Queues `payload` as the next capture frame and writes it.
    pub fn send_capture(&mut self, payload: Vec<u8>, ext: Ext) -> Result<Sent, Down> {
        let was_empty = self.in_flight() == 0;
        match self.session.send(Channel::Capture, payload, ext, now_us()) {
            Ok(Outcome::Done(seq)) => {
                if was_empty || self.held {
                    self.progress_at = Instant::now();
                }
                self.held = false;
                self.flush().map_err(|why| self.fail(why, false))?;
                Ok(Sent::Frame(seq))
            }
            Ok(Outcome::WouldBlock(_)) => {
                if !self.held {
                    self.held = true;
                    self.progress_at = Instant::now();
                }
                Ok(Sent::Wait)
            }
            Err(RtError::Oversize { .. }) => Ok(Sent::TooLarge),
            Err(e) => Err(self.fail(format!("capture send failed: {}", e.name()), false)),
        }
    }

    /// Writes queued frames, then reads and handles what the cloud sends for up to `wait`
    /// (returning soon after the first frame). True when an ack, credit or resume moved
    /// the capture channel on.
    pub fn pump(&mut self, wait: Duration) -> Result<bool, Down> {
        if self.link.is_none() {
            return Err(Down {
                why: "session is not connected".into(),
                reset: false,
            });
        }
        if self.last_ping.elapsed() >= PING_EVERY && self.session.state() == SessionState::Open {
            self.last_ping = Instant::now();
            if let Err(e) = self.session.ping(Vec::new(), now_us()) {
                return Err(self.fail(format!("ping failed: {}", e.name()), false));
            }
        }
        self.drive_commands()
            .map_err(|why| self.close_with(CloseCode::INTERNAL, why))?;
        self.flush().map_err(|why| self.fail(why, false))?;
        let mut progressed = false;
        let mut deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let read = match self.link.as_mut() {
                Some(link) => link.recv(left),
                None => break,
            };
            match read {
                Ok(Some(bytes)) => {
                    progressed |= self.on_bytes(&bytes)?;
                    deadline = deadline.min(Instant::now() + DRAIN_WAIT);
                }
                Ok(None) if left.is_zero() || Instant::now() >= deadline => break,
                Ok(None) => {}
                Err(e) => return Err(self.fail(format!("session read failed: {e}"), false)),
            }
        }
        self.drive_commands()
            .map_err(|why| self.close_with(CloseCode::INTERNAL, why))?;
        self.flush().map_err(|why| self.fail(why, false))?;
        Ok(progressed)
    }

    /// True when a frame, a resume or a held-back send has waited longer than the ack
    /// timeout without the cloud moving the capture channel on.
    pub fn stalled(&self) -> bool {
        self.link.is_some()
            && (self.in_flight() > 0
                || self.held
                || self.session.sender(Channel::Capture).state() != dl_agent_rt::SenderState::Open)
            && self.progress_at.elapsed() > self.settings.ack_timeout
    }

    /// Drops the link because the cloud did not answer in time (see [`Self::stalled`]).
    pub fn give_up(&mut self) -> Down {
        let why = format!(
            "no ack within {} ms ({} capture frames in flight)",
            self.settings.ack_timeout.as_millis(),
            self.in_flight()
        );
        self.close_with(CloseCode::GOING_AWAY, why)
    }

    /// Closes the socket normally (shutdown); also runs when the client is dropped.
    pub fn shutdown(&mut self) {
        if self.link.is_some() {
            self.close_with(CloseCode::NORMAL, "agent stopping".into());
        }
    }

    fn on_bytes(&mut self, bytes: &[u8]) -> Result<bool, Down> {
        let frame = match Frame::decode(bytes, &self.settings.config.limits) {
            Ok(f) => f,
            Err(e) => {
                let why = format!("undecodable frame from the cloud: {}", e.name());
                return Err(self.close_with(close_code_for(&e), why));
            }
        };
        let len = frame.payload.len() as u64;
        match self.session.handle(frame, now_us()) {
            Ok(event) => self.on_event(event, len),
            Err(RtError::ResumeAhead { chan, hwm, .. }) => Err(self.adopt(chan, hwm)),
            // Also with session commands off: an earlier run with them on may have had chan
            // 2 acknowledged, and nothing runs here without them.
            Err(RtError::ResumeConflict {
                chan: Channel::Commands,
                last_acked,
                ..
            }) => Err(self.adopt_commands(last_acked)),
            Err(e) => {
                let why = format!("protocol error from the cloud: {}", e.name());
                Err(self.close_with(close_code_for(&e), why))
            }
        }
    }

    fn on_event(&mut self, event: Event, len: u64) -> Result<bool, Down> {
        if let Some(c) = self.commands.as_mut().filter(|c| c.ready()) {
            match &event {
                Event::Data(frame) if frame.chan == Channel::Commands => {
                    c.on_data(frame);
                    return Ok(false);
                }
                Event::Duplicate {
                    chan: Channel::Commands,
                    seq,
                } => {
                    c.on_duplicate(*seq, len);
                    return Ok(false);
                }
                Event::Acked {
                    chan: Channel::Results,
                    through,
                    ..
                } => {
                    c.on_acked(*through);
                    return Ok(false);
                }
                Event::Refused {
                    chan: Channel::Results,
                    seq,
                    status,
                    body,
                    ..
                } => {
                    c.on_refused(*seq, *status, body);
                    return Ok(false);
                }
                _ => {}
            }
        }
        Ok(match event {
            Event::Acked {
                chan: Channel::Capture,
                released,
                ..
            } => {
                if released > 0 {
                    self.progress_at = Instant::now();
                    self.failures = 0;
                }
                released > 0
            }
            Event::Refused {
                chan: Channel::Capture,
                seq,
                status,
                body,
                released,
            } => {
                self.progress_at = Instant::now();
                self.failures = 0;
                self.log.info(
                    "Session: the cloud refused capture frame {Seq} (HTTP {Status}); {Released} frames settled",
                    &[
                        Value::from(seq),
                        Value::from(i32::from(status)),
                        Value::from(released),
                    ],
                );
                self.refusals.insert(seq, Refusal { status, body });
                true
            }
            Event::RefusalIgnored { chan, seq } => {
                self.log.debug(
                    "Session refusal of {Channel} frame {Seq} ignored: already settled or not sent by this process",
                    &[Value::from(chan.name()), Value::from(seq)],
                );
                false
            }
            Event::Credit {
                chan: Channel::Capture,
                ..
            } => {
                self.progress_at = Instant::now();
                true
            }
            Event::Resumed {
                chan,
                hwm,
                resending,
            } => {
                if chan == Channel::Capture {
                    self.progress_at = Instant::now();
                    self.failures = 0;
                    self.retry_at = None;
                    self.log.info(
                        "Session resumed: the cloud holds capture through seq {Hwm}, {Resending} frames are sent again",
                        &[Value::from(hwm), Value::from(resending)],
                    );
                }
                chan == Channel::Capture
            }
            Event::Pong { rtt_us, .. } => {
                self.log.debug(
                    "Session ping answered in {RttUs} us",
                    &[Value::from(rtt_us)],
                );
                false
            }
            Event::Data(frame) => {
                // Without session commands nothing is committed, so the cloud keeps the
                // frame and sends it again on a later resume.
                self.log.warn(
                    "Session data frame on channel {Channel} seq {Seq} not handled yet; left unacknowledged",
                    &[Value::from(frame.chan.name()), Value::from(frame.seq)],
                );
                false
            }
            Event::Gap {
                chan,
                expected,
                got,
            } => {
                let why = format!("gap on {}: seq {got} came, {expected} was due", chan.name());
                return Err(self.close_with(CloseCode::PROTOCOL_ERROR, why));
            }
            Event::Closed { code, reason } => {
                let why = format!("the cloud closed the session (code {}: {reason})", code.0);
                return Err(self.fail(why, false));
            }
            Event::Acked { .. }
            | Event::Refused { .. }
            | Event::Credit { .. }
            | Event::Duplicate { .. }
            | Event::PeerResumed { .. }
            | Event::Ping { .. } => false,
        })
    }

    /// The cloud holds more of `chan` than this process sent (a restart): continue after
    /// its high-water mark, drop this process's unacknowledged frames of that channel and
    /// reconnect at once.
    fn adopt(&mut self, chan: Channel, hwm: u64) -> Down {
        let sent = self.session.sender(chan).last_sent();
        match self.rebuilt(chan, hwm) {
            Ok(session) => {
                self.log.info(
                    "Session: the cloud already holds {Channel} through seq {Hwm} (this process sent {Sent}); continuing after it",
                    &[Value::from(chan.name()), Value::from(hwm), Value::from(sent)],
                );
                let down = self.fail(format!("re-based {} on seq {hwm}", chan.name()), true);
                self.session = session;
                self.refusals.clear();
                if chan == Channel::Results
                    && let Some(c) = self.commands.as_mut()
                {
                    c.rebased_results();
                }
                // Not a failure: reconnect at once.
                self.retry_at = None;
                self.failures = self.failures.saturating_sub(1);
                down
            }
            Err(e) => self.close_with(
                CloseCode::INTERNAL,
                format!("cannot re-base {} on seq {hwm}: {}", chan.name(), e.name()),
            ),
        }
    }

    /// The cloud acknowledged chan 2 through `hwm` to an earlier run of the agent (RT-1318
    /// S7): the receiver continues after it and the client reconnects at once.
    fn adopt_commands(&mut self, hwm: u64) -> Down {
        let committed = self.session.receiver(Channel::Commands).committed();
        match self.rebuilt_with(None, Some((Channel::Commands, hwm))) {
            Ok(session) => {
                // The chan-2 ack goes before the cloud stores the result, which only the
                // earlier run's memory held: those results may be lost (the cloud re-hands
                // such a command after its lease, docs/protocol/dl-rt-1.md 5.5).
                self.log.warn(
                    "Session: the cloud had commands acknowledged through seq {Hwm} by an earlier run, {Gap} past this process; their results may be lost; continuing after it",
                    &[Value::from(hwm), Value::from(hwm.saturating_sub(committed))],
                );
                let down = self.fail(format!("re-based commands on seq {hwm}"), false);
                self.session = session;
                if let Some(c) = self.commands.as_mut() {
                    c.adopted(hwm);
                }
                self.retry_at = None;
                self.failures = self.failures.saturating_sub(1);
                down
            }
            Err(e) => self.close_with(
                CloseCode::INTERNAL,
                format!("cannot re-base commands on seq {hwm}: {}", e.name()),
            ),
        }
    }

    /// The session state with `chan` continuing after `from` and none of its frames in
    /// flight; the other channels and every receiver are kept.
    fn rebuilt(&self, chan: Channel, from: u64) -> Result<Session, RtError> {
        self.rebuilt_with(Some((chan, from)), None)
    }

    /// The session state with the sender of `sender.0` re-based on `sender.1` (none of its
    /// frames in flight) and the receiver of `receiver.0` on `receiver.1`; the rest is kept.
    fn rebuilt_with(
        &self,
        sender: Option<(Channel, u64)>,
        receiver: Option<(Channel, u64)>,
    ) -> Result<Session, RtError> {
        let senders = Channel::ALL.map(|c| {
            let s = self.session.sender(c);
            match sender {
                Some((chan, from)) if chan == c => ChannelSender::restore(c, from, Vec::new()),
                _ => ChannelSender::restore(c, s.acked(), s.unacked().cloned().collect()),
            }
        });
        let receivers = Channel::ALL.map(|c| {
            let hwm = match receiver {
                Some((chan, hwm)) if chan == c => hwm,
                _ => self.session.receiver(c).committed(),
            };
            ChannelReceiver::with_hwm(c, hwm)
        });
        let [a, b, c, d, e] = senders;
        Session::from_parts(self.settings.config, [a?, b?, c?, d?, e?], receivers)
    }

    /// Queues a close frame, then drops the link.
    fn close_with(&mut self, code: CloseCode, why: String) -> Down {
        if self.session.state() == SessionState::Open
            && let Err(e) = self.session.close(code, &why, now_us())
        {
            self.log.debug(
                "Session close frame not queued: {Error}",
                &[Value::from(e.name())],
            );
        }
        if let Err(flush) = self.flush() {
            self.log.debug(
                "Session close frame not written: {Error}",
                &[Value::from(flush)],
            );
        }
        self.fail(why, false)
    }

    /// Drops the link (unacknowledged frames stay for the next resume unless `reset`) and
    /// backs off.
    fn fail(&mut self, why: String, reset: bool) -> Down {
        if let Some(link) = self.link.take()
            && let Err(e) = link.close()
        {
            self.log.debug(
                "Session socket close failed: {Error}",
                &[Value::from(e.to_string())],
            );
        }
        self.session.disconnect();
        self.held = false;
        if let Some(c) = self.commands.as_mut() {
            c.down();
        }
        self.back_off();
        self.log.warn(
            "Session down: {Reason}; {InFlight} capture frames wait for the next resume, batches go by POST",
            &[Value::from(&why), Value::from(self.in_flight())],
        );
        Down { why, reset }
    }

    fn back_off(&mut self) {
        self.failures = self.failures.saturating_add(1);
        let delay = self.retry.delay_for(self.failures.min(8), None);
        self.retry_at = Some(Instant::now() + delay);
    }

    /// Session commands: finished answers out, chan 2 acknowledged, credit back.
    fn drive_commands(&mut self) -> Result<(), String> {
        match self.commands.as_mut().filter(|c| c.ready()) {
            Some(c) => c
                .drive(&mut self.session, now_us())
                .map_err(|e| format!("session commands failed: {}", e.name())),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> Result<(), String> {
        let Some(link) = self.link.as_mut() else {
            return Ok(());
        };
        while let Some(frame) = self.session.poll_outgoing() {
            let bytes = frame
                .encode(&self.settings.config.limits)
                .map_err(|e| format!("frame not encodable: {}", e.name()))?;
            link.send(&bytes)
                .map_err(|e: LinkError| format!("session write failed: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for SessionClient {
    /// The uploader stopping drops its client: tell the cloud with a normal close.
    fn drop(&mut self) {
        self.shutdown();
    }
}
