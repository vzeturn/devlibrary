//! Latency checks of the agent loop (RT-2078). The timing cases are `#[ignore]`d: run
//! `scripts/perf/run.sh`, which prints `PERF name=value unit` lines and compares them with
//! `docs/perf/dl-agent-budgets.json`. The plain cases pin the behaviour the budgets rely on.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::tests::{agent, wait_running};
use super::*;
use crate::hub::tests_support::FakeHub;
use crate::store::testdir::TestDir;
use crate::supervisor::{Module, ModuleContext};

const HB: &str = r#"{"server_time": 0, "channel": "stable", "heartbeat_seconds": 60, "commands": [], "update_check": false}"#;
const HB_CMD: &str = r#"{"server_time": 0, "channel": "stable", "heartbeat_seconds": 60,
    "commands": [{"id": "c1", "kind": "echo.ping", "module": "echo"}], "update_check": false}"#;

/// Answers every command at once, like the module commands of the products do.
struct Echo;

impl Module for Echo {
    fn name(&self) -> &str {
        "echo"
    }

    fn run(&mut self, ctx: &ModuleContext) -> Result<(), Error> {
        ctx.set_running("ok");
        while !ctx.stop().wait_timeout(Duration::from_millis(2)) {
            while let Some(c) = ctx.next_command() {
                ctx.complete(&c.id, true, &format!("echo {}", c.kind));
            }
        }
        Ok(())
    }
}

fn echo_agent(d: &TestDir, hub: &FakeHub) -> Agent {
    let mut a = agent(d, hub, vec![Arc::new(|| Box::new(Echo))]);
    wait_running(&mut a);
    a
}

fn result_posts(hub: &FakeHub) -> Vec<(String, Value)> {
    hub.seen()
        .into_iter()
        .filter(|s| s.url.contains("/v1/commands/"))
        .map(|s| (s.url, dl_json::parse_slice(&s.body).unwrap()))
        .collect()
}

fn wait_outbox(a: &Agent) {
    let end = Instant::now() + Duration::from_secs(3);
    while a.outbox.is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!a.outbox.is_empty(), "the module answered");
}

/// Seconds (simulated clock) from the heartbeat that delivered a module command to the
/// upload of its result.
fn ack_delay_seconds(d: &TestDir) -> u64 {
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    hub.push(200, HB_CMD);
    let mut a = echo_agent(d, &hub);
    assert_eq!(a.step(1000), None);
    wait_outbox(&a);
    let mut t = 1000;
    while result_posts(&hub).is_empty() {
        t += 1;
        assert!(t < 1000 + 120, "the result never reached the hub");
        assert_eq!(a.step(t), None);
    }
    a.supervisor.stop_all(STOP_WAIT);
    t - 1000
}

#[test]
fn a_module_result_reaches_the_hub_without_waiting_for_the_next_heartbeat() {
    let d = TestDir::new("perf-ack");
    assert!(ack_delay_seconds(&d) <= 1);
}

#[test]
fn a_finished_module_result_is_the_same_body_on_either_path() {
    let d = TestDir::new("perf-ack-body");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    hub.push(200, HB_CMD);
    let mut a = echo_agent(&d, &hub);
    a.step(1000);
    wait_outbox(&a);
    a.step(1001);
    let posts = result_posts(&hub);
    assert_eq!(posts.len(), 1);
    assert!(posts[0].0.ends_with("/v1/commands/c1/result"));
    assert_eq!(posts[0].1.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        posts[0].1.get("output").and_then(Value::as_str),
        Some("echo echo.ping")
    );
    // Sent once: later ticks and the next heartbeat do not repeat it.
    a.step(1002);
    a.step(1061);
    assert_eq!(result_posts(&hub).len(), 1);
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn a_down_hub_is_not_retried_every_second_for_results() {
    let d = TestDir::new("perf-ack-down");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    hub.push(200, HB_CMD);
    let mut a = echo_agent(&d, &hub);
    a.step(1000); // the heartbeat delivers the command; its result is sent at once or queued
    wait_outbox(&a);
    // From now on the hub is down.
    *hub.default.lock().unwrap() = None;
    for _ in 0..20 {
        hub.push_down();
    }
    let before = hub.seen().len();
    for t in 1001..1021 {
        a.step(t);
    }
    let tries = hub.seen().len() - before;
    assert!(tries <= 1, "{tries} uploads in 20 s of a down hub");
    assert!(!a.outbox.is_empty(), "the result stays queued");
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
fn the_liveness_beat_has_the_same_bytes_with_or_without_fsync() {
    let d = TestDir::new("perf-beat-bytes");
    let beat = watchdog::Beat {
        at: 1000,
        hub_at: 990,
        version: "1.2.3".into(),
        pid: 7,
        channel: "stable".into(),
        skew: 0,
        links: Vec::new(),
    };
    watchdog::write_beat(&d.0, &beat).unwrap();
    let path = d.0.join(watchdog::BEAT_FILE);
    let written = std::fs::read(&path).unwrap();
    // Re-writing the document it holds with the durable writer gives the same bytes.
    let doc = crate::store::read_json(&path).unwrap().unwrap();
    let durable = d.0.join("durable.json");
    crate::store::write_json(&durable, &doc).unwrap();
    assert_eq!(written, std::fs::read(&durable).unwrap());
    assert_eq!(watchdog::read_beat(&d.0).unwrap().at, 1000);
    assert!(!d.0.join("heartbeat.json.tmp").exists());
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn perf(name: &str, value: f64, unit: &str) {
    println!("PERF {name}={value:.3} {unit}");
}

fn time_us(n: u32, mut f: impl FnMut()) -> f64 {
    let mut v = Vec::new();
    for _ in 0..n {
        let t = Instant::now();
        f();
        v.push(t.elapsed().as_secs_f64() * 1e6);
    }
    median(v)
}

#[test]
#[ignore = "timing: run through scripts/perf/run.sh"]
fn perf_heartbeat_parts() {
    let d = TestDir::new("perf-parts");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    let mut a = agent(&d, &hub, Vec::new());
    a.step(1000);
    perf(
        "part_body",
        time_us(200, || drop(a.heartbeat_body(2000))),
        "us",
    );
    perf(
        "part_survey",
        time_us(200, || drop(a.survey_due(2000))),
        "us",
    );
    perf("part_put_beat", time_us(100, || a.put_beat(2000)), "us");
    let id = a.hub.identity().clone();
    perf(
        "part_sign",
        time_us(100, || {
            drop(id.sign("POST", "/v1/heartbeat", b"{}", 2000).unwrap())
        }),
        "us",
    );
    let body = a.heartbeat_body(2000);
    perf(
        "part_hub_heartbeat",
        time_us(100, || drop(a.hub.heartbeat(&body).unwrap())),
        "us",
    );
    perf(
        "part_selftest",
        time_us(100, || a.post_install_selftest()),
        "us",
    );
    a.supervisor.stop_all(STOP_WAIT);
}

#[test]
#[ignore = "timing: run through scripts/perf/run.sh"]
fn perf_agent_loop() {
    // Cold start: construct, boot and the first loop step (one heartbeat to a fake hub).
    let mut cold = Vec::new();
    for i in 0..15 {
        let d = TestDir::new(&format!("perf-cold-{i}"));
        let hub = FakeHub::default();
        *hub.default.lock().unwrap() = Some((200, HB.into()));
        let t = Instant::now();
        let mut a = agent(&d, &hub, Vec::new());
        a.boot().unwrap();
        a.step(1000);
        cold.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(result_posts(&hub).len(), 0);
        a.supervisor.stop_all(STOP_WAIT);
    }
    perf("cold_start_to_first_heartbeat", median(cold), "ms");

    // Heartbeat: body, signature, JSON both ways, answer handling; the hub is in process.
    let d = TestDir::new("perf-hb");
    let hub = FakeHub::default();
    *hub.default.lock().unwrap() = Some((200, HB.into()));
    let mut a = agent(&d, &hub, Vec::new());
    a.step(1000);
    let mut hb = Vec::new();
    for i in 0..300u64 {
        a.next_heartbeat = 0;
        let t = Instant::now();
        a.step(2000 + i);
        hb.push(t.elapsed().as_secs_f64() * 1e3);
    }
    perf("heartbeat_cpu", median(hb), "ms");

    // Idle step: the loop body when no heartbeat is due.
    a.next_heartbeat = u64::MAX;
    let t = Instant::now();
    let n = 20_000u64;
    for i in 0..n {
        a.step(5000 + i);
    }
    let per = t.elapsed().as_secs_f64() * 1e6 / n as f64;
    perf("idle_step", per, "us");
    perf("idle_cpu_per_minute", per * 60.0 / 1e3, "ms");
    a.supervisor.stop_all(STOP_WAIT);

    // Command acknowledgement delay on the simulated clock.
    let d = TestDir::new("perf-ack-time");
    perf("command_ack_delay", ack_delay_seconds(&d) as f64, "s");
}
