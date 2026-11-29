//! Commands down and results up on the dl-rt/1 session (RT-1318 S7,
//! `docs/protocol/dl-rt-1.md` "Commands and results payloads"). Off unless
//! `Agent:Session:Commands`: the client then advertises `MM-Session-Caps: commands` and
//! the cloud sends each command as one chan-2 data frame (the UTF-8 JSON of the command,
//! as the command socket's text message).
//!
//! Execution is the command channel's own ([`CommandChannel::run_job`]: the redelivery
//! cache, the panic guard and the hop stamps) on a [`keyed_pool`] beside the uploader
//! thread, with the socket path's ordering ([`runs_alone`]). A result is kept in the
//! result outbox before it goes up as one chan-3 data frame (exactly
//! `SyncCommandResult::to_json`); chan 2 is acknowledged cumulatively only through frames
//! whose result is in the outbox (or that carried nothing to answer), and an outbox entry
//! is confirmed only by the cloud's chan-3 ack. With the session down the outbox posts it
//! over HTTP as it does for the command socket.
//!
//! Credit: every chan-2 frame uses its payload length of the credit granted on this
//! connection; it is granted back once the frame's result is ready, so the cloud never has
//! more commands in flight than the initial credit holds.
//!
//! One run per command id in flight: the cloud re-hands a command still running here (on
//! a new connection, at a new seq, after its lease); that frame waits for the run already
//! going and is answered (and acknowledged) with it, so the command runs once and its
//! result goes up once. A frame whose run did not happen (cancelled, or no pool) runs when
//! the cloud sends it again.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use dl_agent_rt::{Channel, Error as RtError, Ext, Frame, Outcome, Session, SessionState};
use dl_uuid::Uuid;

use crate::commands::CommandChannel;
use crate::commands::channel::runs_alone;
use crate::commands::keyed_pool::{self, KeyedQueue};
use crate::contracts::WireJson;
use crate::contracts::wire::{SyncCommand, SyncCommandResult};
use crate::reporting::{Logger, Value};
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

/// The upgrade header that lists what the agent takes on the session (comma list,
/// case-insensitive).
pub const CAPS_HEADER: &str = "MM-Session-Caps";

/// The capability: commands on chan 2, results on chan 3.
pub const CAPS_COMMANDS: &str = "commands";

/// Where the command service puts its channel for the session client (the uploader is
/// built before the command service; both share the slot).
pub type CommandSlot = Arc<OnceLock<Arc<CommandChannel>>>;

/// An empty slot.
pub fn command_slot() -> CommandSlot {
    Arc::new(OnceLock::new())
}

/// How often the intake thread checks that the agent is still running.
const INTAKE_POLL: Duration = Duration::from_millis(100);

/// A command of chan-2 frame `.0`, got at `.2` (epoch µs).
type Job = (u64, SyncCommand, i64);

/// The answer to command `.1` of frame `.0`; `None`: the run was cancelled (agent
/// stopping).
type Finished = (u64, Uuid, Option<SyncCommandResult>);

struct Pool {
    jobs: mpsc::Sender<Job>,
    /// Behind a lock only so the client stays `Sync` (the uploader shares it with its
    /// POST threads); only the uploader thread reads it.
    finished: Mutex<mpsc::Receiver<Finished>>,
}

/// A chan-2 frame not acknowledged and granted back yet.
struct Pending {
    /// Its payload length: the credit it used.
    len: u64,
    /// The connection it used that credit on.
    epoch: u64,
    /// Its result is in the outbox (or it needs none): it may be acknowledged.
    done: bool,
    /// Its credit was granted back on `epoch`.
    granted: bool,
    /// Its command and when it came (`None`: unreadable, answered at once).
    command: Option<(SyncCommand, i64)>,
    /// Given to the pool (by itself or as the run of another frame of the same id).
    queued: bool,
}

impl Pending {
    fn id(&self) -> Option<Uuid> {
        self.command.as_ref().map(|(c, _)| c.command_id)
    }
}

/// The command side of a [`super::SessionClient`] (see the module docs).
pub(crate) struct SessionCommands {
    slot: CommandSlot,
    pool: Option<Pool>,
    ctx: Option<Ctx>,
    frames: BTreeMap<u64, Pending>,
    /// Results ready and not written on chan 3 yet.
    unsent: VecDeque<SyncCommandResult>,
    /// Results written on chan 3 and not acknowledged, by chan-3 seq.
    sent: BTreeMap<u64, Uuid>,
    /// Command ids in the pool, with the frame that runs them.
    running: HashMap<Uuid, u64>,
    /// Credit of re-sent frames this side no longer tracks (granted back at once).
    loose_credit: u64,
    epoch: u64,
    log: Logger,
}

impl SessionCommands {
    pub(crate) fn new(slot: CommandSlot, log: &Logger) -> SessionCommands {
        SessionCommands {
            slot,
            pool: None,
            ctx: None,
            frames: BTreeMap::new(),
            unsent: VecDeque::new(),
            sent: BTreeMap::new(),
            running: HashMap::new(),
            loose_credit: 0,
            epoch: 0,
            log: log.clone(),
        }
    }

    /// The command channel is there: the session may take commands.
    pub(crate) fn ready(&self) -> bool {
        self.slot.get().is_some()
    }

    /// Commands queued or running, or results not written yet.
    pub(crate) fn busy(&self) -> bool {
        !self.unsent.is_empty() || self.frames.values().any(|p| !p.done)
    }

    /// A new connection is up: earlier grants are void; the pool starts on first use.
    pub(crate) fn connected(&mut self, ctx: &Ctx) {
        self.epoch += 1;
        self.loose_credit = 0;
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
        if self.pool.is_none() {
            self.start();
        }
    }

    /// Starts the pool thread: the keyed pool runs the commands while the outbox posts
    /// the results that wait past the socket wait (as the command socket does).
    fn start(&mut self) {
        let (Some(channel), Some(ctx)) = (self.slot.get().cloned(), self.ctx.clone()) else {
            return;
        };
        let (jobs, intake) = mpsc::channel::<Job>();
        let (answers, finished) = mpsc::channel::<Finished>();
        let log = self.log.clone();
        let spawned = std::thread::Builder::new()
            .name("session-commands".into())
            .spawn(move || {
                let workers = channel.workers();
                channel.results().post_beside(&ctx, || {
                    keyed_pool::run(
                        workers,
                        |(seq, command, received): Job| {
                            let answer = channel.run_job(&command, received, &ctx);
                            if answers.send((seq, command.command_id, answer)).is_err() {
                                // The client is gone: the result is in the outbox, which
                                // posts it over HTTP.
                                log.debug(
                                    "Session client gone before command {Id} finished; its result goes by HTTP",
                                    &[Value::from(command.command_id)],
                                );
                            }
                        },
                        |queue| take_jobs(&intake, queue, &ctx),
                    );
                });
            });
        match spawned {
            Ok(_) => {
                self.pool = Some(Pool {
                    jobs,
                    finished: Mutex::new(finished),
                });
            }
            Err(e) => self.log.error(
                "Session command pool not started: {Error}; session commands wait for a reconnect",
                &[Value::from(e.to_string())],
            ),
        }
    }

    /// A fresh chan-2 frame: its command goes to the pool; an unreadable one is answered
    /// rejected at once (or, without a readable id, only acknowledged).
    pub(crate) fn on_data(&mut self, frame: &Frame) {
        let len = frame.payload.len() as u64;
        if self.frames.contains_key(&frame.seq) {
            // Sent again after the receiver was re-based: queued or answered already, or
            // its run did not happen and it goes now.
            self.on_duplicate(frame.seq, len);
            return;
        }
        let received = hop_clock::now_micros();
        let text = String::from_utf8_lossy(&frame.payload);
        let command = match SyncCommand::from_json(&text) {
            Ok(command) => Some((command, received)),
            Err(e) => {
                self.log.warn(
                    "Session command frame {Seq} could not be read: {Error}",
                    &[Value::from(frame.seq), Value::from(e.to_string())],
                );
                None
            }
        };
        let readable = command.is_some();
        self.frames.insert(
            frame.seq,
            Pending {
                len,
                epoch: self.epoch,
                done: false,
                granted: false,
                command,
                queued: false,
            },
        );
        if readable {
            self.dispatch(frame.seq);
        } else {
            self.unreadable(frame.seq, &text);
            self.mark_done(frame.seq);
        }
    }

    /// A chan-2 frame received before (a resend after a resume): it is not run again; its
    /// credit comes back with its result, or at once when it is no longer tracked.
    pub(crate) fn on_duplicate(&mut self, seq: u64, len: u64) {
        match self.frames.get_mut(&seq) {
            Some(p) => {
                p.len = len;
                p.epoch = self.epoch;
                p.granted = false;
                // Its run did not happen (cancelled, or no pool): it goes now.
                self.dispatch(seq);
            }
            None => self.loose_credit = self.loose_credit.saturating_add(len),
        }
    }

    /// The cloud stored the results through chan-3 seq `through`.
    pub(crate) fn on_acked(&mut self, through: u64) {
        let Some(channel) = self.slot.get() else {
            return;
        };
        let rest = self.sent.split_off(&through.saturating_add(1));
        for id in std::mem::replace(&mut self.sent, rest).into_values() {
            channel.results().confirm(id);
        }
    }

    /// The cloud refused the chan-3 frame `seq` (S6 semantics: the HTTP answer the same
    /// result would get). A refusal is final, as a refused HTTP post is for the outbox: the
    /// result is dropped (logged), not posted again.
    pub(crate) fn on_refused(&mut self, seq: u64, status: u16, body: &str) {
        let Some(id) = self.sent.remove(&seq) else {
            self.log.warn(
                "Session: the cloud refused result frame {Seq} ({Status}: {Body}), which this process no longer tracks",
                &[Value::from(seq), Value::from(status), Value::from(body)],
            );
            return;
        };
        self.log.warn(
            "Session: the cloud refused the result of command {Id} ({Status}: {Body}); it is dropped",
            &[Value::from(id), Value::from(status), Value::from(body)],
        );
        if let Some(channel) = self.slot.get() {
            channel.results().confirm(id);
        }
    }

    /// The link is down: what waits for the session goes by HTTP now.
    pub(crate) fn down(&mut self) {
        let Some(channel) = self.slot.get() else {
            return;
        };
        for id in self.sent.values() {
            channel.results().expedite(*id);
        }
        for r in self.unsent.drain(..) {
            channel.results().expedite(r.command_id);
        }
    }

    /// Chan 3 was re-based on the cloud's mark: the frames written are gone, their results
    /// go by HTTP.
    pub(crate) fn rebased_results(&mut self) {
        self.down();
        self.sent.clear();
    }

    /// Chan 2 continues after `hwm` (the cloud acknowledged that much to an earlier run).
    pub(crate) fn adopted(&mut self, hwm: u64) {
        self.frames.retain(|&seq, _| seq > hwm);
    }

    /// Takes the finished answers, writes the results on chan 3, acknowledges chan 2
    /// through the highest contiguous answered frame and grants their credit back.
    pub(crate) fn drive(&mut self, session: &mut Session, now_us: u64) -> Result<(), RtError> {
        let finished: Vec<Finished> = self
            .pool
            .as_ref()
            .map(|p| {
                p.finished
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .try_iter()
                    .collect()
            })
            .unwrap_or_default();
        for (seq, id, answer) in finished {
            self.finished(seq, id, answer);
        }
        let open = session.state() == SessionState::Open;
        if open {
            self.write_results(session, now_us);
        } else {
            self.down();
        }
        self.commit(session, now_us)?;
        if open {
            self.grant(session, now_us)?;
        }
        let committed = session.receiver(Channel::Commands).committed();
        let epoch = self.epoch;
        self.frames
            .retain(|&seq, p| seq > committed || !(p.granted || p.epoch != epoch));
        Ok(())
    }

    fn write_results(&mut self, session: &mut Session, now_us: u64) {
        while let Some(result) = self.unsent.front() {
            let payload = result.to_json().into_bytes();
            let id = result.command_id;
            match session.send(Channel::Results, payload, Ext::NONE, now_us) {
                Ok(Outcome::Done(seq)) => {
                    self.unsent.pop_front();
                    self.sent.insert(seq, id);
                }
                Ok(Outcome::WouldBlock(_)) => break,
                Err(e) => {
                    self.unsent.pop_front();
                    self.log.warn(
                        "Result of command {Id} not sent on the session ({Error}); it goes by HTTP",
                        &[Value::from(id), Value::from(e.name())],
                    );
                    if let Some(channel) = self.slot.get() {
                        channel.results().expedite(id);
                    }
                }
            }
        }
    }

    fn commit(&mut self, session: &mut Session, now_us: u64) -> Result<(), RtError> {
        let rx = session.receiver(Channel::Commands);
        let (committed, received) = (rx.committed(), rx.received());
        let mut through = committed;
        for (&seq, p) in self.frames.range(committed.saturating_add(1)..) {
            if seq != through + 1 || !p.done || seq > received {
                break;
            }
            through = seq;
        }
        if through > committed {
            session.commit(Channel::Commands, through, now_us)?;
        }
        Ok(())
    }

    fn grant(&mut self, session: &mut Session, now_us: u64) -> Result<(), RtError> {
        let epoch = self.epoch;
        let mut bytes = std::mem::take(&mut self.loose_credit);
        for p in self.frames.values_mut() {
            if p.done && !p.granted && p.epoch == epoch {
                bytes = bytes.saturating_add(p.len);
                p.granted = true;
            }
        }
        if bytes > 0 {
            session.grant(Channel::Commands, bytes, now_us)?;
        }
        Ok(())
    }

    fn mark_done(&mut self, seq: u64) {
        if let Some(p) = self.frames.get_mut(&seq) {
            p.done = true;
        }
    }

    /// The run of command `id` (frame `seq`) ended: every frame of that id waiting for it
    /// is answered with it; after a cancelled run they go again when the cloud resends them.
    fn finished(&mut self, seq: u64, id: Uuid, answer: Option<SyncCommandResult>) {
        if self.running.get(&id) == Some(&seq) {
            self.running.remove(&id);
        }
        let done = answer.is_some();
        for p in self.frames.values_mut() {
            if !p.done && p.id() == Some(id) {
                p.queued = false;
                p.done = done;
            }
        }
        match answer {
            Some(result) => self.unsent.push_back(result),
            None => self.log.warn(
                "Session command {Id} (frame {Seq}) was cancelled; it runs when the cloud sends it again",
                &[Value::from(id), Value::from(seq)],
            ),
        }
    }

    /// Gives frame `seq` to the pool unless it is answered or queued already, or its
    /// command id is running for another frame (then it is answered with that run).
    fn dispatch(&mut self, seq: u64) {
        let Some(p) = self.frames.get_mut(&seq) else {
            return;
        };
        if p.done || p.queued {
            return;
        }
        let Some((command, received)) = p.command.clone() else {
            return;
        };
        let id = command.command_id;
        if let Some(&first) = self.running.get(&id) {
            p.queued = true;
            self.log.info(
                "Session command {Id} came again on frame {Seq} while it runs for frame {First}; answered once with that run",
                &[Value::from(id), Value::from(seq), Value::from(first)],
            );
            return;
        }
        if self.submit((seq, command, received)) {
            self.running.insert(id, seq);
            if let Some(p) = self.frames.get_mut(&seq) {
                p.queued = true;
            }
        }
    }

    /// Hands `job` to the pool; false when there is none (the frame runs when the cloud
    /// sends it again).
    fn submit(&mut self, job: Job) -> bool {
        let job = match &self.pool {
            Some(pool) => match pool.jobs.send(job) {
                Ok(()) => return true,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        // The pool thread ended (it never should while the client lives): start another.
        self.log.error(
            "Session command pool is not running; it is started again",
            &[],
        );
        self.pool = None;
        // What the old pool held is lost with it: those frames run when the cloud sends
        // them again.
        self.running.clear();
        for p in self.frames.values_mut().filter(|p| !p.done) {
            p.queued = false;
        }
        self.start();
        let seq = job.0;
        if self.pool.as_ref().is_none_or(|p| p.jobs.send(job).is_err()) {
            self.log.error(
                "Session command frame {Seq} not run: no command pool; it runs when the cloud sends it again",
                &[Value::from(seq)],
            );
            return false;
        }
        true
    }

    /// RT-1309 on the session: an unread command with an id still gets a terminal answer.
    fn unreadable(&mut self, seq: u64, text: &str) {
        let Some(channel) = self.slot.get() else {
            return;
        };
        match dl_json::parse(text) {
            Ok(value) => {
                if let Some(result) = channel.unreadable(&value) {
                    channel.results().enqueue_for_socket(&result);
                    self.unsent.push_back(result);
                }
            }
            Err(_) => self.log.warn(
                "Session command frame {Seq} is not JSON; acknowledged without an answer",
                &[Value::from(seq)],
            ),
        }
    }
}

/// Moves the commands from the client to the pool, in frame order, until the client is
/// gone or the agent stops.
fn take_jobs(intake: &mpsc::Receiver<Job>, queue: &KeyedQueue<Job>, ctx: &Ctx) {
    loop {
        match intake.recv_timeout(INTAKE_POLL) {
            Ok(job) => {
                if runs_alone(&job.1) {
                    queue.submit_alone(job);
                } else {
                    let key = job.1.aggregate_key.clone();
                    queue.submit(&key, job);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if !ctx.is_done() => {}
            Err(_) => return,
        }
    }
}
