//! The module against a fake SMILE PMS cloud on a local socket: enroll, token, hello (with
//! the ops this build runs), an op round trip, journal replays, a reconnect after a close,
//! retired and bad frames, terminal stops and `pms.reconnect`.

mod support;

use std::time::Duration;

use dl_agent::supervisor::ModuleState;
use dl_agent_pms::keystore::IDENTITY_FILE;
use dl_agent_pms::wire;
use dl_json::Value;
use support::{
    End, Ext, FakeCloud, FakeExec, Session, TestDir, custom_op, metric, module, op_id, rig, section,
};

const MIGRATE_FRAME: &str = include_str!("../testdata/agent-protocol/migrate.json");
const READ_FRAME: &str = include_str!("../testdata/agent-protocol/op-read.json");

#[test]
fn enrolls_runs_ops_and_reconnects_after_a_close() {
    let dir = TestDir::new("e2e");
    let cloud = FakeCloud::start(
        "CODE-1",
        vec![
            Session::new(&[op_id(1)], End::Close(1011)),
            Session::new(&[op_id(2)], End::Hold),
        ],
    );
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");

    let seen = cloud.wait(10_000, |s| s.results.len() == 2);
    assert_eq!(
        seen.results,
        [
            (op_id(1), "applied".to_owned()),
            (op_id(2), "applied".to_owned())
        ]
    );
    assert_eq!(seen.enrolls, 1);
    assert!(seen.tokens >= 1);
    assert_eq!(seen.streams, 2);
    assert_eq!(seen.hellos.len(), 2);
    for h in &seen.hellos {
        assert!(h.starts_with("dl-agent-") && h.len() <= 32, "{h}");
    }
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);

    // Enrolled for good: identity written, the one-time code scrubbed from the file.
    assert!(dir.path("state").join(IDENTITY_FILE).is_file());
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(!text.contains("enrollment_code"), "{text}");

    let st = r.tick_until(5000, |s| {
        s.state == ModuleState::Running
            && metric(s, "ops_ok") == Some(2)
            && metric(s, "reconnects") == Some(1)
            // The worker counts the op (ops_ok) before it ends (ops_inflight): wait for both.
            && metric(s, "ops_inflight") == Some(0)
    });
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    assert_eq!(st.detail, format!("connected to {}", cloud.base));
    assert_eq!(metric(&st, "ops_ok"), Some(2), "{:?}", st.metrics);
    assert_eq!(metric(&st, "reconnects"), Some(1), "{:?}", st.metrics);
    assert_eq!(metric(&st, "ops_inflight"), Some(0));
    assert!(metric(&st, "last_op_unix").unwrap_or(0) > 0);

    let status = r.command("pms.status");
    assert!(status.ok);
    let v = dl_json::parse(&status.output).unwrap();
    assert_eq!(v.get("connected").and_then(Value::as_bool), Some(true));
    assert_eq!(v.get("ops_ok").and_then(Value::as_u64), Some(2));
    // A close the agent can recover from is not a problem report.
    assert!(r.codes().is_empty(), "{:?}", r.codes());

    // pms.reconnect closes the stream normally and connects again.
    assert!(r.command("pms.reconnect").ok);
    let seen = cloud.wait(5000, |s| s.hellos.len() == 3);
    assert_eq!(seen.hellos.len(), 3);
    assert_eq!(seen.closes, [1000]);
    assert!(r.stop() < Duration::from_secs(3));
    assert_eq!(
        cloud.wait(2000, |s| s.closes.len() == 2).closes,
        [1000, 1000]
    );
}

#[test]
fn a_refused_code_parks_the_module_with_an_auth_report() {
    let dir = TestDir::new("refused");
    let cloud = FakeCloud::start("CODE-1", Vec::new());
    let cfg = support::write_config(&dir, &cloud.base, Some("WRONG"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Degraded);
    assert_eq!(st.state, ModuleState::Degraded, "{st:?}");
    assert!(st.detail.starts_with("enrollment refused"), "{}", st.detail);
    assert!(st.detail.contains("pms-enroll --force"), "{}", st.detail);
    assert!(!st.detail.contains("WRONG"), "{}", st.detail);
    assert_eq!(r.codes(), ["pms_auth_failed"]);
    assert_eq!(cloud.seen().refused_enrolls, 1);
    assert!(!dir.path("state").join(IDENTITY_FILE).exists());
    assert_eq!(r.tick_until(0, |_| true).restarts, 0);
    assert!(r.stop() < Duration::from_secs(2));
}

#[test]
fn a_superseded_close_parks_until_pms_reconnect() {
    let dir = TestDir::new("superseded");
    let cloud = FakeCloud::start("CODE-1", vec![Session::new(&[], End::Close(4409))]);
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| {
        s.state == ModuleState::Degraded && s.detail.contains("pms.reconnect")
    });
    assert_eq!(st.state, ModuleState::Degraded, "{st:?}");
    assert!(st.detail.contains("SmilePmsAgent"), "{}", st.detail);
    assert_eq!(r.codes(), ["pms_stream_failed"]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        cloud.seen().streams,
        1,
        "a terminal stop must not reconnect by itself"
    );

    assert!(r.command("pms.reconnect").ok);
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    assert_eq!(cloud.seen().streams, 2);
    assert!(r.stop() < Duration::from_secs(3));
}

/// The result frame for `id`.
fn result<'a>(frames: &'a [Value], id: &str) -> &'a Value {
    frames
        .iter()
        .find(|f| f.get("id").and_then(Value::as_str) == Some(id))
        .unwrap_or_else(|| panic!("no result for {id}: {frames:?}"))
}

fn err_code(v: &Value) -> Option<&str> {
    v.get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
}

#[test]
fn hello_names_the_ops_and_replays_are_answered_from_the_journal() {
    let dir = TestDir::new("replay");
    let keyed = custom_op(&op_id(1), &[("request_key", "rk-A".into())]);
    let replay_hit = custom_op(
        &op_id(2),
        &[("request_key", "rk-A".into()), ("replay", true.into())],
    );
    let replay_miss = custom_op(
        &op_id(3),
        &[("request_key", "rk-other".into()), ("replay", true.into())],
    );
    // A read carries `request_key: null` (the key stays, its value is null).
    let mut read = dl_json::parse(READ_FRAME).unwrap();
    if let Value::Object(o) = &mut read {
        o.insert("id", op_id(4));
    }
    let read = dl_json::to_string(&read);
    let mm_pms = custom_op(&op_id(5), &[("target_db", "MM_PMS".into())]);
    let cloud = FakeCloud::start(
        "CODE-1",
        vec![
            Session::frames(vec![keyed], End::Close(1011)),
            // A migrate frame from a cloud on the old contract is ignored, not fatal.
            Session::frames(
                vec![MIGRATE_FRAME.to_owned(), replay_hit, replay_miss, read],
                End::Hold,
            ),
            Session::frames(vec![mm_pms], End::Hold),
        ],
    );
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let exec = FakeExec::new(Duration::ZERO);
    let mut r = rig(module(exec.clone()), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let seen = cloud.wait(10_000, |s| s.results.len() == 4);
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);
    assert_eq!(
        seen.results.len(),
        4,
        "closes {:?} results {:?}",
        seen.closes,
        seen.results
    );

    let hello = &seen.hello_frames[0];
    assert_eq!(hello.get("schema_version").and_then(Value::as_i64), Some(0));
    assert_eq!(hello.get("contract_max").and_then(Value::as_i64), Some(1));
    let ops: Vec<&str> = hello
        .get("ops")
        .and_then(Value::as_array)
        .expect("hello.ops")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    // The registry's hello: the new names, then the old ones inside the alias window.
    let reg = dl_agent_pms::registry::Registry::load().unwrap();
    let all = reg.effective(None, &[]).unwrap();
    assert_eq!(ops, reg.hello_ops(&all));
    assert_eq!(ops.len(), 749 + reg.aliases().len());
    assert!(ops.contains(&"fo.hotel.get.date@1") && ops.contains(&"fo.hotelDate.get@1"));
    // An old cloud never sees the extension keys.
    for k in ["profile", "registry_hash", "registry_ver"] {
        assert!(
            hello.get(k).is_none(),
            "{k} sent to a cloud that never advertised hello_ext"
        );
    }
    let f = &seen.result_frames;
    assert_eq!(f.len(), 4, "{f:?}");
    let first = result(f, &op_id(1));
    assert_eq!(first.get("status").and_then(Value::as_str), Some("applied"));
    assert_eq!(first.get("replayed"), None);
    let hit = result(f, &op_id(2));
    assert_eq!(hit.get("status").and_then(Value::as_str), Some("applied"));
    assert_eq!(hit.get("replayed").and_then(Value::as_bool), Some(true));
    let miss = result(f, &op_id(3));
    assert_eq!(miss.get("status").and_then(Value::as_str), Some("rejected"));
    assert_eq!(err_code(miss), Some(wire::ERR_REQUEST_KEY_UNKNOWN));
    let read = result(f, &op_id(4));
    assert_eq!(read.get("status").and_then(Value::as_str), Some("applied"));
    // Only the keyed write and the read ran; both replays were answered by the journal.
    assert_eq!(exec.started(), 2);

    let status = dl_json::parse(&r.command("pms.status").output).unwrap();
    let journal = status.get("journal").expect("journal");
    assert_eq!(journal.get("entries").and_then(Value::as_u64), Some(1));
    assert_eq!(journal.get("full").and_then(Value::as_bool), Some(false));
    let ops = status.get("ops").and_then(Value::as_array).expect("ops");
    assert_eq!(ops.len(), 749 + reg.aliases().len());

    // An op for a database outside SMILE_FO/POS/BO is a bad frame: the agent closes.
    assert!(r.command("pms.reconnect").ok);
    let seen = cloud.wait(5000, |s| s.closes.contains(&wire::CLOSE_BAD_FRAME));
    assert!(
        seen.closes.contains(&wire::CLOSE_BAD_FRAME),
        "{:?}",
        seen.closes
    );
    assert_eq!(seen.results.len(), 4);
    assert_eq!(exec.started(), 2);
    r.stop();
}

/// The hello of a session as the keys it carries.
fn hello_keys(v: &Value) -> Vec<String> {
    v.as_object()
        .unwrap()
        .iter()
        .map(|(k, _)| k.to_string())
        .collect()
}

const EXT_KEYS: [&str; 3] = ["profile", "registry_hash", "registry_ver"];

/// The extension keys of a hello, checked against the registry the agent carries.
fn assert_ext(hello: &Value, profile: Option<&str>) {
    let reg = dl_agent_pms::registry::Registry::load().unwrap();
    assert_eq!(
        hello.get("registry_hash").and_then(Value::as_str),
        Some(reg.hash.as_str())
    );
    assert_eq!(
        hello.get("registry_ver").and_then(Value::as_i64),
        Some(reg.version)
    );
    assert_eq!(hello.get("profile").and_then(Value::as_str), profile);
}

#[test]
fn a_cloud_that_never_advertised_hello_ext_never_sees_the_extension() {
    let dir = TestDir::new("ext-never");
    // Two sessions: the strict fake cloud counts any extra hello key as a protocol error (seen.bad).
    let cloud = FakeCloud::start_ext(
        "CODE-1",
        vec![
            Session::new(&[op_id(1)], End::Close(1011)),
            Session::new(&[op_id(2)], End::Hold),
        ],
        Ext::Never,
    );
    let cfg = support::write_config_with(
        &dir,
        &cloud.base,
        Some("CODE-1"),
        &[("profile", "smile-pms".into())],
    );
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    r.tick_until(5000, |s| s.state == ModuleState::Running);
    let seen = cloud.wait(10_000, |s| {
        s.hello_frames.len() == 2 && s.results.len() == 2
    });
    assert_eq!(seen.hello_frames.len(), 2, "{seen:?}");
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);
    for h in &seen.hello_frames {
        assert_eq!(
            hello_keys(h),
            [
                "type",
                "protocol",
                "agent_version",
                "schema_version",
                "contract_max",
                "ops"
            ]
        );
        for k in EXT_KEYS {
            assert!(h.get(k).is_none(), "{k}");
        }
    }
    r.stop();
}

#[test]
fn the_extension_is_sent_once_the_token_answer_advertised_it() {
    let dir = TestDir::new("ext-token");
    let cloud = FakeCloud::start_ext(
        "CODE-1",
        vec![Session::new(&[op_id(1)], End::Hold)],
        Ext::Token,
    );
    let cfg = support::write_config_with(
        &dir,
        &cloud.base,
        Some("CODE-1"),
        &[("profile", "smile-pms".into())],
    );
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    r.tick_until(5000, |s| s.state == ModuleState::Running);
    let seen = cloud.wait(10_000, |s| !s.hello_frames.is_empty());
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);
    assert_ext(&seen.hello_frames[0], Some("smile-pms"));
    // The hello lists the profile only: 305 new names plus their old names.
    let ops = seen.hello_frames[0]
        .get("ops")
        .and_then(Value::as_array)
        .unwrap();
    let reg = dl_agent_pms::registry::Registry::load().unwrap();
    assert_eq!(
        ops.len(),
        reg.hello_ops(&reg.effective(Some("smile-pms"), &[]).unwrap())
            .len()
    );
    r.stop();
}

#[test]
fn the_extension_is_sent_after_a_cfg_advertised_it() {
    let dir = TestDir::new("ext-cfg");
    let cloud = FakeCloud::start_ext(
        "CODE-1",
        vec![
            Session::new(&[op_id(1)], End::Close(1011)),
            Session::new(&[op_id(2)], End::Hold),
        ],
        Ext::Cfg,
    );
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    r.tick_until(5000, |s| s.state == ModuleState::Running);
    let seen = cloud.wait(10_000, |s| s.hello_frames.len() == 2);
    assert_eq!(seen.hello_frames.len(), 2, "{seen:?}");
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);
    // The cfg comes after the first hello, so the first one is plain; the reconnect carries the extension.
    for k in EXT_KEYS {
        assert!(seen.hello_frames[0].get(k).is_none());
    }
    assert_ext(&seen.hello_frames[1], None);
    assert!(seen.hello_frames[1].get("profile").is_none());
    r.stop();
}

/// RT-1318: the queue is bounded. Over the cap an op is answered at once, never dropped.
#[test]
fn an_op_over_the_inflight_cap_is_answered_busy_and_the_others_apply() {
    let dir = TestDir::new("busy");
    let ids: Vec<String> = (1..=wire::INFLIGHT_CAP as u32 + 1).map(op_id).collect();
    let cloud = FakeCloud::start("CODE-1", vec![Session::new(&ids, End::Hold)]);
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let exec = FakeExec::new(Duration::from_secs(1));
    let mut r = rig(module(exec), section(&cfg));
    r.tick_until(5000, |s| s.state == ModuleState::Running);

    let seen = cloud.wait(10_000, |s| s.results.len() == ids.len());
    let failed: Vec<_> = seen
        .results
        .iter()
        .filter(|(_, s)| s != "applied")
        .collect();
    assert_eq!(failed, [&(ids[ids.len() - 1].clone(), "failed".to_owned())]);
}
