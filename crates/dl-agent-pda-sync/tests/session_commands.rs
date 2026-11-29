//! RT-1318 S7: commands down on channel 2 and results up on channel 3 of the dl-rt/1
//! session, against the in-process fake session server of `session_support`. The
//! command channel is the real one (redelivery cache, keyed pool, result outbox) over a
//! hand-written executor and result poster.

mod outbox_support;
mod session_support;
mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dl_agent_pda_sync::commands::result_outbox::{PostOutcome, ResultPoster};
use dl_agent_pda_sync::commands::{
    ChannelError, CommandChannel, CommandChannelParts, CommandError, CommandExecutor,
    Result as CommandResult,
};
use dl_agent_pda_sync::config::{AgentOptions, ManualClock, SharedClock, Timestamp};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::time::DateTimeOffset;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, ResultHops, SyncCommand, SyncCommandResult,
};
use dl_agent_pda_sync::session::{CAPS_HEADER, CommandSlot, command_slot};
use dl_agent_pda_sync::transport::RetryPolicy;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_json::Value as Json;
use dl_uuid::Uuid;
use session_support::Fx;

const START: i64 = 1_794_729_600;
const ACK: Duration = Duration::from_secs(5);

/// Runs each command as applied after `sql`, recording when each run started and ended.
/// The command log of an expired command reads as cancelled `cancel_recorded` times
/// (a run that ends with no answer), then as empty.
#[derive(Default)]
struct RecordingExecutor {
    sql: Duration,
    runs: Mutex<Vec<(Uuid, Instant, Instant)>>,
    cancel_recorded: Mutex<usize>,
}

impl RecordingExecutor {
    fn runs(&self) -> Vec<(Uuid, Instant, Instant)> {
        self.runs.lock().unwrap().clone()
    }
    fn count(&self) -> usize {
        self.runs.lock().unwrap().len()
    }
}

impl CommandExecutor for RecordingExecutor {
    fn execute(&self, c: &SyncCommand, _ctx: &Ctx) -> CommandResult<SyncCommandResult> {
        let started = Instant::now();
        std::thread::sleep(self.sql);
        self.runs
            .lock()
            .unwrap()
            .push((c.command_id, started, Instant::now()));
        Ok(SyncCommandResult {
            command_id: c.command_id,
            status: CommandStatus::Applied,
            reason: None,
            result: Some(Json::String(c.type_.clone())),
            at_utc: DateTimeOffset::from_unix_seconds(START).unwrap(),
            exec_ms: None,
            hops: ResultHops::default(),
        })
    }

    fn find_recorded(&self, _id: Uuid, _ctx: &Ctx) -> CommandResult<Option<SyncCommandResult>> {
        let cancel = {
            let mut left = self.cancel_recorded.lock().unwrap();
            let cancel = *left > 0;
            *left = left.saturating_sub(1);
            cancel
        };
        if cancel {
            Err(CommandError::Cancelled)
        } else {
            Ok(None)
        }
    }
}

/// The HTTP result endpoint: records every post and acks it.
#[derive(Default)]
struct RecordingPoster {
    posted: Mutex<Vec<Uuid>>,
    posts: AtomicUsize,
}

impl RecordingPoster {
    fn posted(&self) -> Vec<Uuid> {
        self.posted.lock().unwrap().clone()
    }
}

impl ResultPoster for RecordingPoster {
    fn post(&self, r: &SyncCommandResult, _ctx: &Ctx) -> Result<PostOutcome, ChannelError> {
        self.posts.fetch_add(1, Ordering::SeqCst);
        self.posted.lock().unwrap().push(r.command_id);
        Ok(PostOutcome::Acked)
    }
}

struct T {
    fx: Fx,
    exec: Arc<RecordingExecutor>,
    poster: Arc<RecordingPoster>,
    channel: Arc<CommandChannel>,
}

fn clock() -> SharedClock {
    Arc::new(ManualClock::new(Timestamp::from_unix_seconds(START)))
}

/// A session fixture with commands on and the command channel over `exec`.
fn with_commands(sql: Duration) -> T {
    with_commands_credit(sql, None)
}

/// As [`with_commands`], the agent granting `credit` bytes on channel 2 when given.
fn with_commands_credit(sql: Duration, credit: Option<u64>) -> T {
    let slot: CommandSlot = command_slot();
    let fx = match credit {
        Some(c) => Fx::with_commands_credit(ACK, slot.clone(), c),
        None => Fx::with_commands(ACK, slot.clone()),
    };
    let exec = Arc::new(RecordingExecutor {
        sql,
        ..RecordingExecutor::default()
    });
    let poster = Arc::new(RecordingPoster::default());
    let channel = Arc::new(CommandChannel::with_poster(
        CommandChannelParts {
            http: fx.agent.http.clone(),
            tokens: fx.agent.tokens.clone(),
            executor: exec.clone(),
            retry: RetryPolicy {
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(2),
                ..RetryPolicy::default()
            },
            options: AgentOptions::default(),
            clock: clock(),
            tenant_id: None,
        },
        &fx.env.log,
        poster.clone(),
    ));
    assert!(slot.set(channel.clone()).is_ok());
    T {
        fx,
        exec,
        poster,
        channel,
    }
}

fn command(type_: &str, aggregate: &str) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.to_owned(),
        aggregate_key: aggregate.to_owned(),
        expected_hash: None,
        payload: Json::Null,
        created_by: "clerk-7".to_owned(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn post(check: i64) -> SyncCommand {
    command("order.item_post", &format!("check:3:{check}"))
}

impl T {
    /// Queues `c` on the cloud's channel 2 (the payload is the command's JSON).
    fn send(&self, c: &SyncCommand) {
        self.send_raw(c.to_json().into_bytes());
    }

    fn send_raw(&self, payload: Vec<u8>) {
        self.fx.hub(|h| h.commands_out.push_back(payload));
    }

    fn results(&self) -> Vec<SyncCommandResult> {
        self.fx.hub(|h| {
            h.results
                .iter()
                .map(|r| SyncCommandResult::from_json(r).expect("a result frame"))
                .collect()
        })
    }

    /// Every command id answered, on channel 3 or by HTTP.
    fn answered(&self) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = self.results().iter().map(|r| r.command_id).collect();
        ids.extend(self.poster.posted());
        ids
    }

    fn acked(&self) -> u64 {
        self.fx.hub(|h| h.command_acks.last().copied().unwrap_or(0))
    }

    fn until(&mut self, what: &str, done: impl Fn(&T) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}"
            );
            self.fx.cycle();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn unstamped(r: &SyncCommandResult) -> SyncCommandResult {
    SyncCommandResult {
        hops: ResultHops::default(),
        ..r.clone()
    }
}

#[test]
fn with_commands_off_no_caps_header_goes_and_a_command_frame_is_left_unacknowledged() {
    let mut fx = Fx::new(Some(ACK));
    let c = post(1);
    fx.hub(|h| h.commands_out.push_back(c.to_json().into_bytes()));
    fx.cycle_until("the command frame", |fx| {
        fx.session_logs()
            .iter()
            .any(|l| l.contains("not handled yet"))
    });
    let headers = fx.hub(|h| h.upgrades[0].clone());
    assert_eq!(header(&headers, CAPS_HEADER), None);
    for _ in 0..5 {
        fx.cycle();
    }
    assert!(fx.hub(|h| h.command_acks.is_empty()), "nothing acked");
    assert!(fx.hub(|h| h.results.is_empty()), "nothing answered");
}

#[test]
fn a_command_frame_runs_and_its_result_goes_up_on_channel_3_and_channel_2_is_acked() {
    let mut t = with_commands(Duration::ZERO);
    let c = post(1);
    t.send(&c);
    t.until("the result and the ack", |t| {
        t.results().len() == 1 && t.acked() == 1
    });
    let headers = t.fx.hub(|h| h.upgrades[0].clone());
    assert_eq!(header(&headers, CAPS_HEADER).as_deref(), Some("commands"));
    let r = &t.results()[0];
    assert_eq!(r.command_id, c.command_id);
    assert_eq!(r.status, CommandStatus::Applied);
    assert_eq!(r.result, Some(Json::String("order.item_post".into())));
    // Hops kept: received, started and finished stamped in order.
    let (rx, st, fin) = (
        r.hops.t_received.unwrap(),
        r.hops.t_started.unwrap(),
        r.hops.t_finished.unwrap(),
    );
    assert!(rx <= st && st <= fin, "{rx} {st} {fin}");
    assert_eq!(t.exec.count(), 1);
    // Dropped from the outbox on the channel-3 ack, never posted.
    t.until("the result ack", |t| t.channel.pending_results().is_empty());
    assert!(t.poster.posted().is_empty(), "nothing went by HTTP");
}

#[test]
fn channel_2_is_acked_only_with_the_result_in_the_outbox_which_keeps_it_until_channel_3_acks() {
    let mut t = with_commands(Duration::ZERO);
    t.fx.hub(|h| h.ack_results = false);
    let c = post(1);
    t.send(&c);
    t.until("the ack of the command", |t| t.acked() == 1);
    assert_eq!(t.channel.pending_results(), [c.command_id]);
    assert_eq!(t.results().len(), 1);
    // No channel-3 ack: it stays for the HTTP fallback (after the socket wait).
    for _ in 0..20 {
        t.fx.cycle();
    }
    assert_eq!(t.channel.pending_results(), [c.command_id]);
}

#[test]
fn a_redelivered_command_id_is_answered_from_the_stored_result_without_a_second_run() {
    let mut t = with_commands(Duration::ZERO);
    let c = post(1);
    t.send(&c);
    t.until("the first answer", |t| {
        t.results().len() == 1 && t.acked() == 1
    });
    t.send(&c);
    t.until("both answers", |t| t.results().len() == 2 && t.acked() == 2);
    assert_eq!(t.exec.count(), 1, "ran once");
    let results = t.results();
    assert_eq!(unstamped(&results[0]), unstamped(&results[1]));
}

#[test]
fn a_command_resent_after_a_resume_while_it_runs_is_not_run_again() {
    let mut t = with_commands(Duration::from_millis(300));
    // The link drops right after the command went out: the cloud resends it on resume.
    t.fx.hub(|h| h.drop_after_commands = Some(1));
    let c = post(1);
    t.send(&c);
    t.until("the result and the ack", |t| {
        !t.results().is_empty() && t.acked() == 1
    });
    assert!(t.fx.hub(|h| h.upgrades.len()) >= 2, "reconnected");
    assert_eq!(t.exec.count(), 1, "ran once");
    assert!(t.results().iter().all(|r| r.command_id == c.command_id));
}

#[test]
fn an_unreadable_payload_is_rejected_on_channel_3_and_acked_so_the_channel_moves_on() {
    let mut t = with_commands(Duration::ZERO);
    let unreadable = Uuid::new_v4();
    t.send_raw(format!("{{\"command_id\":\"{unreadable}\",\"type\":5}}").into_bytes());
    t.send_raw(b"not json at all".to_vec());
    let c = post(1);
    t.send(&c);
    t.until("the three acks", |t| {
        t.acked() == 3 && t.results().len() == 2
    });
    let results = t.results();
    let rejected = results
        .iter()
        .find(|r| r.command_id == unreadable)
        .expect("the unreadable command is answered");
    assert_eq!(rejected.status, CommandStatus::Rejected);
    assert!(
        rejected
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("could not be read")),
        "{:?}",
        rejected.reason
    );
    assert!(results.iter().any(|r| r.command_id == c.command_id));
    assert_eq!(t.exec.count(), 1);
}

#[test]
fn an_unacknowledged_result_goes_by_http_once_the_session_is_down() {
    let mut t = with_commands(Duration::ZERO);
    t.fx.hub(|h| {
        h.ack_results = false;
        h.drop_on_result = Some(1);
        h.accept_upgrades = Some(1);
    });
    let c = post(1);
    t.send(&c);
    t.until("the HTTP post of the result", |t| {
        t.poster.posted().contains(&c.command_id)
    });
    assert!(t.channel.pending_results().is_empty());
    assert_eq!(t.exec.count(), 1);
}

#[test]
fn a_command_that_runs_alone_waits_for_the_earlier_ones_and_holds_the_later_ones() {
    let mut t = with_commands(Duration::from_millis(60));
    let first = post(1);
    let alone = command("order.table_transfer", "check:3:1");
    let after = post(2);
    for c in [&first, &alone, &after] {
        t.send(c);
    }
    t.until("three results", |t| {
        t.results().len() == 3 && t.acked() == 3
    });
    let runs = t.exec.runs();
    let run = |id: Uuid| *runs.iter().find(|r| r.0 == id).unwrap();
    let (a, b, c) = (
        run(first.command_id),
        run(alone.command_id),
        run(after.command_id),
    );
    assert!(
        b.1 >= a.2,
        "the transfer started after the earlier post ended"
    );
    assert!(
        c.1 >= b.2,
        "the later post started after the transfer ended"
    );
}

#[test]
fn the_same_command_id_on_both_paths_runs_once_and_gets_the_same_result() {
    let mut t = with_commands(Duration::ZERO);
    let c = post(1);
    // The command socket (or long-poll) answered it first ...
    let first = t.channel.answer(&c, &Ctx::background()).unwrap();
    // ... then the cloud delivers the same id on the session.
    t.send(&c);
    t.until("the session answer", |t| {
        t.results().len() == 1 && t.acked() == 1
    });
    assert_eq!(t.exec.count(), 1, "the redelivery cache answered");
    assert_eq!(unstamped(&t.results()[0]), unstamped(&first));
}

#[test]
fn after_an_agent_restart_the_cloud_acked_commands_are_adopted_and_the_next_one_runs() {
    let mut t = with_commands(Duration::ZERO);
    // An earlier process had commands 1..=5 acknowledged.
    t.fx.hub(|h| h.commands_acked = 5);
    let c = post(1);
    t.send(&c);
    t.until("the result and the ack", |t| {
        t.results().len() == 1 && t.acked() == 6
    });
    assert_eq!(t.results()[0].command_id, c.command_id);
    assert_eq!(t.exec.count(), 1);
}

#[test]
fn the_idle_wait_reads_the_session_so_a_command_is_answered_without_another_cycle() {
    let mut t = with_commands(Duration::ZERO);
    t.until("the session to come up", |t| {
        t.fx.hub(|h| !h.upgrades.is_empty())
    });
    for _ in 0..5 {
        t.fx.cycle();
    }
    let c = post(1);
    t.send(&c);
    let uploader = t.fx.uploader.as_mut().unwrap();
    assert!(uploader.listens());
    let started = Instant::now();
    let woken = uploader.listen(
        Duration::from_millis(800),
        &|d: Duration| {
            std::thread::sleep(d);
            false
        },
        &Ctx::background(),
    );
    assert!(!woken);
    assert!(started.elapsed() >= Duration::from_millis(700));
    assert_eq!(t.results().len(), 1, "answered inside the idle wait");
    assert_eq!(t.acked(), 1);
}

#[test]
fn with_commands_off_a_channel_2_mark_of_an_earlier_run_is_adopted_and_capture_goes_on() {
    let mut fx = Fx::new(Some(ACK));
    // An earlier run, with session commands on, had commands 1..=5 acknowledged.
    fx.hub(|h| h.commands_acked = 5);
    fx.enqueue(1);
    fx.cycle_until("the adoption", |fx| {
        fx.session_logs()
            .iter()
            .any(|l| l.contains("acknowledged through seq 5"))
    });
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    // The re-based session takes the next batches.
    let posted = fx.posts();
    fx.enqueue(2);
    fx.cycle_until("the outbox to drain", |fx| fx.depth() == 0);
    assert_eq!(fx.posts(), posted, "stored over the session, not posted");
    for _ in 0..10 {
        fx.cycle();
    }
    let upgrades = fx.hub(|h| h.upgrades.len());
    assert!(upgrades <= 2, "no reconnect loop: {upgrades} upgrades");
}

#[test]
fn a_result_the_cloud_refuses_on_channel_3_is_logged_and_dropped_not_posted() {
    let mut t = with_commands(Duration::ZERO);
    t.fx.hub(|h| {
        h.refuse_results
            .push_back((422, "{\"error\":\"bad_result\"}".into()))
    });
    let c = post(1);
    t.send(&c);
    t.until("the refusal handled", |t| {
        t.acked() == 1 && t.results().len() == 1 && t.channel.pending_results().is_empty()
    });
    assert!(
        t.poster.posted().is_empty(),
        "a refused result is not posted"
    );
    assert!(
        t.fx.session_logs()
            .iter()
            .any(|l| l.contains("refused the result") && l.contains("422")),
        "the refusal is logged"
    );
    // The channels go on.
    let d = post(2);
    t.send(&d);
    t.until("the next result stored", |t| {
        t.results().len() == 2 && t.acked() == 2 && t.channel.pending_results().is_empty()
    });
    assert!(t.poster.posted().is_empty());
}

#[test]
fn a_cancelled_run_goes_again_when_the_cloud_resends_its_frame_so_channel_2_moves_on() {
    let mut t = with_commands(Duration::ZERO);
    *t.exec.cancel_recorded.lock().unwrap() = 1;
    // The link drops once the later command is answered: both frames come again.
    t.fx.hub(|h| h.drop_on_result = Some(1));
    let mut expired = post(1);
    expired.expires_at_utc = Some(DateTimeOffset::from_unix_seconds(START - 60).unwrap());
    let next = post(1);
    t.send(&expired);
    t.send(&next);
    t.until("both frames acked", |t| t.acked() == 2);
    assert!(t.fx.hub(|h| h.upgrades.len()) >= 2, "reconnected");
    let results = t.results();
    let r = results
        .iter()
        .find(|r| r.command_id == expired.command_id)
        .expect("answered after the resend");
    assert_eq!(r.status, CommandStatus::Rejected);
    assert!(t.answered().contains(&next.command_id));
    assert_eq!(t.exec.count(), 1, "the later command ran once");
}

#[test]
fn a_command_re_handed_at_a_new_seq_while_it_runs_runs_once_and_both_frames_are_acked() {
    let mut t = with_commands(Duration::from_millis(800));
    t.fx.hub(|h| h.drop_after_commands = Some(1));
    let c = post(1);
    t.send(&c);
    t.until("the session to open again", |t| {
        t.fx.hub(|h| h.upgrades.len() >= 2)
    });
    assert_eq!(t.exec.count(), 0, "the first run still goes on");
    // The cloud re-hands the running command on the new connection, at seq 2.
    t.send(&c);
    t.until("both frames acked", |t| t.acked() == 2);
    for _ in 0..20 {
        t.fx.cycle();
    }
    assert_eq!(t.exec.count(), 1, "ran once");
    assert_eq!(t.answered(), [c.command_id], "one result");
}

/// Ten commands through a channel-2 credit of about two payloads: each answer grants its
/// credit back, also across a reconnect (`drop_after` frames into the first connection).
fn ten_commands_through_a_small_credit(drop_after: Option<usize>) {
    let len = post(1).to_json().len() as u64;
    let mut t = with_commands_credit(Duration::ZERO, Some(len * 2 + len / 2));
    t.fx.hub(|h| h.drop_after_commands = drop_after);
    let commands: Vec<SyncCommand> = (0..10).map(post).collect();
    for c in &commands {
        t.send(c);
    }
    t.until("ten answers and acks", |t| {
        t.acked() == 10
            && commands
                .iter()
                .all(|c| t.answered().contains(&c.command_id))
    });
    assert_eq!(t.exec.count(), 10, "each ran once");
    if drop_after.is_some() {
        assert!(t.fx.hub(|h| h.upgrades.len()) >= 2, "reconnected");
    }
}

#[test]
fn ten_commands_go_through_a_two_command_credit() {
    ten_commands_through_a_small_credit(None);
}

#[test]
fn ten_commands_go_through_a_two_command_credit_across_a_reconnect() {
    ten_commands_through_a_small_credit(Some(3));
}
