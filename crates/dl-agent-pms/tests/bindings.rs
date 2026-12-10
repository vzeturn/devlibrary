//! One install, several clouds (RT-2016, ADR 0012): the default binding of older installs keeps
//! working, a named binding is added and removed while the others keep streaming, two clouds
//! call at the same time, and a binding's op allow-list narrows its hello and its executor.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use dl_agent::supervisor::ModuleState;
use dl_agent_pms::keystore::IDENTITY_FILE;
use dl_json::{Value, json};
use support::{End, FakeCloud, FakeExec, Session, TestDir, custom_op, module, op_id, rig, section};

fn bind_dir(dir: &TestDir, name: &str) -> PathBuf {
    dir.path("bindings").join(name)
}

/// Writes `bindings/<name>/config.json` for `cloud` with `code` (and `ops` when given).
fn add_binding(dir: &TestDir, name: &str, cloud: &str, code: &str, ops: Option<&[&str]>) {
    let d = bind_dir(dir, name);
    std::fs::create_dir_all(&d).unwrap();
    let mut o = json!({"cloud_url": cloud, "enrollment_code": code});
    if let Some(ops) = ops {
        o.as_object_mut().unwrap().insert(
            "allowed_ops",
            Value::Array(ops.iter().map(|s| Value::from(*s)).collect()),
        );
    }
    std::fs::write(d.join("config.json"), dl_json::to_string(&o)).unwrap();
}

fn hello_ops(v: &Value) -> Vec<String> {
    v.get("ops")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn an_old_single_config_still_runs_as_the_default_binding() {
    let dir = TestDir::new("b-legacy");
    let cloud = FakeCloud::start("CODE-1", vec![Session::new(&[op_id(1)], End::Hold)]);
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.detail, format!("connected to {}", cloud.base), "{st:?}");
    let seen = cloud.wait(5000, |s| s.results.len() == 1);
    assert_eq!(seen.results, [(op_id(1), "applied".to_owned())]);
    assert!(dir.path("state").join(IDENTITY_FILE).is_file());
    // Unprefixed metrics, no binding keys in the status: the shape older consoles read.
    let status = dl_json::parse(&r.command("pms.status").output).unwrap();
    assert!(status.get("binding").is_none() && status.get("bindings").is_none());
    assert!(r.stop() < Duration::from_secs(5));
}

#[test]
fn two_clouds_call_at_the_same_time_each_with_its_own_credentials() {
    let dir = TestDir::new("b-two");
    let pms = FakeCloud::start(
        "PMS-CODE",
        vec![Session::new(&[op_id(1), op_id(2)], End::Hold)],
    );
    let pur = FakeCloud::start(
        "PUR-CODE",
        vec![Session::new(&[op_id(3), op_id(4)], End::Hold)],
    );
    let cfg = support::write_config(&dir, &pms.base, Some("PMS-CODE"));
    add_binding(&dir, "pur", &pur.base, "PUR-CODE", None);
    let exec = FakeExec::new(Duration::from_millis(150));
    let mut r = rig(module(exec.clone()), section(&cfg));
    let st = r.tick_until(8000, |s| {
        s.state == ModuleState::Running && s.detail.contains("pur:")
    });
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    assert!(st.detail.contains("default: connected to"), "{}", st.detail);

    let a = pms.wait(8000, |s| s.results.len() == 2);
    let b = pur.wait(8000, |s| s.results.len() == 2);
    assert_eq!(a.results.len(), 2, "{a:?}");
    assert_eq!(b.results.len(), 2, "{b:?}");
    assert!(a.results.iter().all(|(_, s)| s == "applied"));
    assert!(b.results.iter().all(|(_, s)| s == "applied"));
    assert_eq!((a.enrolls, b.enrolls), (1, 1));
    // Each cloud redeemed only its own code (a foreign code would have been refused).
    assert_eq!((a.refused_enrolls, b.refused_enrolls), (0, 0));
    assert!(a.bad.is_empty() && b.bad.is_empty());

    // Separate identity and key per cloud.
    let id_a = std::fs::read_to_string(dir.path("state").join(IDENTITY_FILE)).unwrap();
    let id_b =
        std::fs::read_to_string(bind_dir(&dir, "pur").join("state").join(IDENTITY_FILE)).unwrap();
    assert!(!id_a.is_empty() && !id_b.is_empty());
    let key = |p: &Path| std::fs::read_to_string(p.join("agent.key")).unwrap();
    assert_ne!(
        key(&dir.path("state")),
        key(&bind_dir(&dir, "pur").join("state"))
    );
    // The one-time codes are scrubbed from both files.
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("PMS-CODE"));
    let pur_cfg = std::fs::read_to_string(bind_dir(&dir, "pur").join("config.json")).unwrap();
    assert!(!pur_cfg.contains("PUR-CODE"), "{pur_cfg}");

    // pms.status per binding.
    let pur_status = dl_json::parse(
        &r.command_with("pms.status", json!({"binding": "pur"}))
            .output,
    )
    .unwrap();
    assert_eq!(
        pur_status.get("binding").and_then(Value::as_str),
        Some("pur")
    );
    assert_eq!(
        pur_status.get("connected").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        pur_status
            .get("bindings")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    let unknown = r.command_with("pms.status", json!({"binding": "nope"}));
    assert!(
        !unknown.ok && unknown.output.contains("unknown binding"),
        "{}",
        unknown.output
    );
    assert!(r.stop() < Duration::from_secs(6));
}

#[test]
fn a_binding_is_added_and_removed_without_touching_the_others() {
    let dir = TestDir::new("b-addrm");
    let pms = FakeCloud::start("PMS-CODE", vec![Session::new(&[op_id(1)], End::Hold)]);
    let cfg = support::write_config(&dir, &pms.base, Some("PMS-CODE"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let before = pms.wait(5000, |s| s.results.len() == 1);
    assert_eq!((before.streams, before.enrolls), (1, 1));

    // Add: PMS keeps its one stream.
    let pur = FakeCloud::start("PUR-CODE", vec![Session::new(&[op_id(2)], End::Hold)]);
    add_binding(&dir, "pur", &pur.base, "PUR-CODE", None);
    let b = pur.wait(8000, |s| s.results.len() == 1);
    assert_eq!(b.results, [(op_id(2), "applied".to_owned())]);
    let mid = pms.seen();
    assert_eq!(
        (mid.streams, mid.enrolls),
        (1, 1),
        "PMS was reconnected: {mid:?}"
    );
    assert!(mid.closes.is_empty());

    // Remove: PUR's stream is closed normally, PMS still has its one stream.
    std::fs::remove_dir_all(bind_dir(&dir, "pur")).unwrap();
    let b = pur.wait(8000, |s| !s.closes.is_empty());
    assert_eq!(b.closes, [1000], "{b:?}");
    let st = r.tick_until(3000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let after = pms.seen();
    assert_eq!((after.streams, after.enrolls), (1, 1), "{after:?}");
    assert!(after.closes.is_empty());
    assert!(r.stop() < Duration::from_secs(6));
}

#[test]
fn a_dead_binding_does_not_take_the_others_down() {
    let dir = TestDir::new("b-isolated");
    let pms = FakeCloud::start("PMS-CODE", vec![Session::new(&[op_id(1)], End::Hold)]);
    let cfg = support::write_config(&dir, &pms.base, Some("PMS-CODE"));
    // PUR's code is wrong: its enrolment is refused for good.
    let pur = FakeCloud::start("OTHER", vec![]);
    add_binding(&dir, "pur", &pur.base, "WRONG", None);
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(8000, |s| {
        s.state == ModuleState::Degraded && s.detail.contains("pur:")
    });
    assert!(
        st.detail.contains("pur:") && st.detail.contains("enrollment refused"),
        "{st:?}"
    );
    assert!(!st.detail.contains("default: not"), "{st:?}");
    let seen = pms.wait(5000, |s| s.results.len() == 1);
    assert_eq!(seen.results, [(op_id(1), "applied".to_owned())]);
    assert!(r.stop() < Duration::from_secs(6));
}

#[test]
fn a_binding_allow_list_narrows_the_hello_and_the_executor() {
    let dir = TestDir::new("b-ops");
    let pms = FakeCloud::start("PMS-CODE", vec![Session::new(&[op_id(1)], End::Hold)]);
    let cfg = support::write_config(&dir, &pms.base, Some("PMS-CODE"));
    let frame = custom_op(&op_id(9), &[("op", Value::from("fo.folioLogDef.update"))]);
    let pur = FakeCloud::start("PUR-CODE", vec![Session::frames(vec![frame], End::Hold)]);
    add_binding(
        &dir,
        "pur",
        &pur.base,
        "PUR-CODE",
        Some(&["fo.hotelDate.get"]),
    );
    let exec = FakeExec::new(Duration::ZERO);
    let mut r = rig(module(exec.clone()), section(&cfg));
    let st = r.tick_until(8000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let b = pur.wait(8000, |s| s.results.len() == 1);
    assert_eq!(b.results, [(op_id(9), "rejected".to_owned())], "{b:?}");
    // The one allowed op, under its new name and its old one (the alias window).
    let ops = hello_ops(&b.hello_frames[0]);
    assert_eq!(ops, ["fo.hotel.get.date@1", "fo.hotelDate.get@1"]);
    let a = pms.wait(5000, |s| s.results.len() == 1);
    assert!(
        hello_ops(&a.hello_frames[0]).len() > 3,
        "the default binding keeps every op"
    );
    assert_eq!(
        exec.started(),
        1,
        "only the default binding's op reached the executor"
    );
    assert!(r.stop() < Duration::from_secs(6));
}

/// Writes `bindings/<name>/config.json` with a profile (and `ops` when given).
fn add_profile_binding(
    dir: &TestDir,
    name: &str,
    cloud: &str,
    code: &str,
    profile: &str,
    ops: Option<&[&str]>,
) {
    add_binding(dir, name, cloud, code, ops);
    let p = bind_dir(dir, name).join("config.json");
    let mut v = dl_json::parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
    v.as_object_mut().unwrap().insert("profile", profile);
    std::fs::write(p, dl_json::to_string(&v)).unwrap();
}

#[test]
fn a_binding_profile_limits_the_hello_and_refuses_ops_outside_it() {
    let dir = TestDir::new("b-profile");
    // fo.hotelDate.get is an smile-pms op: under the azolo-pur profile it is refused, by either name.
    let old = custom_op(&op_id(5), &[("op", Value::from("fo.hotelDate.get"))]);
    let new = custom_op(&op_id(6), &[("op", Value::from("fo.hotel.get.date"))]);
    let pur = FakeCloud::start("PUR-CODE", vec![Session::frames(vec![old, new], End::Hold)]);
    let none = FakeCloud::start("NONE", vec![]);
    let cfg = dir.path("config.json"); // no default config: the profile binding alone
    add_profile_binding(&dir, "pur", &pur.base, "PUR-CODE", "azolo-pur", None);
    let _ = none;
    let exec = FakeExec::new(Duration::ZERO);
    let mut r = rig(module(exec.clone()), section(&cfg));
    let st = r.tick_until(8000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let b = pur.wait(8000, |s| s.results.len() == 2);
    assert_eq!(b.results.len(), 2, "{b:?}");
    for frame in &b.result_frames {
        assert_eq!(
            frame.get("status").and_then(Value::as_str),
            Some("rejected")
        );
        let e = frame.get("error").unwrap();
        assert_eq!(e.get("code").and_then(Value::as_str), Some("OP_REJECTED"));
        assert_eq!(
            e.get("message").and_then(Value::as_str),
            Some("op_not_allowed_for_this_cloud")
        );
    }
    assert_eq!(
        exec.started(),
        0,
        "nothing outside the profile reached the executor"
    );
    let reg = dl_agent_pms::registry::Registry::load().unwrap();
    let want = reg.hello_ops(&reg.effective(Some("azolo-pur"), &[]).unwrap());
    assert_eq!(hello_ops(&b.hello_frames[0]), want);
    assert!(!want.iter().any(|o| o.starts_with("fo.hotel.get.date@")));
    assert!(r.stop() < Duration::from_secs(6));
}

#[test]
fn allowed_ops_outside_the_profile_is_an_invalid_binding() {
    let dir = TestDir::new("b-profile-wide");
    let pur = FakeCloud::start("PUR-CODE", vec![]);
    add_profile_binding(
        &dir,
        "pur",
        &pur.base,
        "PUR-CODE",
        "azolo-pur",
        Some(&["fo.hotelDate.get"]),
    );
    let cfg = dir.path("config.json");
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Degraded);
    assert!(st.detail.contains("outside profile azolo-pur"), "{st:?}");
    assert_eq!(r.codes(), ["pms_config_invalid"]);
    assert_eq!(pur.seen().enrolls, 0);
    // An unknown profile is refused the same way.
    let dir2 = TestDir::new("b-profile-unknown");
    add_profile_binding(&dir2, "pur", &pur.base, "PUR-CODE", "nope", None);
    let mut r2 = rig(
        module(FakeExec::new(Duration::ZERO)),
        section(&dir2.path("config.json")),
    );
    let st = r2.tick_until(5000, |s| s.state == ModuleState::Degraded);
    assert!(st.detail.contains("not in the registry"), "{st:?}");
    r.stop();
    r2.stop();
}

#[test]
fn an_allow_list_with_an_unknown_op_is_an_invalid_binding_not_a_crash() {
    let dir = TestDir::new("b-badops");
    let pur = FakeCloud::start("PUR-CODE", vec![]);
    add_binding(&dir, "pur", &pur.base, "PUR-CODE", Some(&["nope.op"]));
    let cfg = dir.path("config.json"); // no default config: PUR alone
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Degraded);
    assert!(st.detail.contains("nope.op"), "{st:?}");
    assert_eq!(r.codes(), ["pms_config_invalid"]);
    assert_eq!(pur.seen().enrolls, 0);
    assert!(r.stop() < Duration::from_secs(3));
}

#[test]
fn one_install_serves_three_clouds_and_removing_a_binding_leaves_the_others_connected() {
    let dir = TestDir::new("b-three");
    let sess = || vec![Session::new(&[op_id(1)], End::Hold)];
    let pur = FakeCloud::start("PUR-CODE", sess());
    let pms = FakeCloud::start("PMS-CODE", sess());
    // BO is entered twice: removed, then added back with a fresh enrolment.
    let bo = FakeCloud::start("BO-CODE", vec![sess().remove(0), sess().remove(0)]);
    let cfg = support::write_config_with(
        &dir,
        &pur.base,
        Some("PUR-CODE"),
        &[("profile", "azolo-pur".into())],
    );
    add_profile_binding(&dir, "pms", &pms.base, "PMS-CODE", "smile-pms", None);
    add_binding(&dir, "bo", &bo.base, "BO-CODE", Some(&["fo.hotelDate.get"]));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(10_000, |s| {
        s.state == ModuleState::Running && s.detail.contains("pms:") && s.detail.contains("bo:")
    });
    assert_eq!(st.state, ModuleState::Running, "{st:?}");

    // All three sessions ready, one stream each, no protocol errors.
    let ready = |c: &FakeCloud| c.wait(10_000, |s| s.streams == 1 && !s.hello_frames.is_empty());
    let (p0, m0, b0) = (ready(&pur), ready(&pms), ready(&bo));
    for s in [&p0, &m0, &b0] {
        assert_eq!((s.enrolls, s.streams, s.tokens), (1, 1, 1), "{s:?}");
        assert!(s.bad.is_empty(), "{:?}", s.bad);
    }

    // Each cloud sees only its own profile's ops in the hello.
    let reg = dl_agent_pms::registry::Registry::load().unwrap();
    let want = |profile: &str| reg.hello_ops(&reg.effective(Some(profile), &[]).unwrap());
    let pur_ops = hello_ops(&p0.hello_frames[0]);
    let pms_ops = hello_ops(&m0.hello_frames[0]);
    assert_eq!(pur_ops, want("azolo-pur"));
    assert_eq!(pms_ops, want("smile-pms"));
    assert_ne!(pur_ops, pms_ops);
    assert_eq!(
        hello_ops(&b0.hello_frames[0]),
        ["fo.hotel.get.date@1", "fo.hotelDate.get@1"]
    );

    // Remove "bo": its stream closes normally, the other two are not touched.
    std::fs::remove_dir_all(bind_dir(&dir, "bo")).unwrap();
    let b1 = bo.wait(8000, |s| !s.closes.is_empty());
    assert_eq!(b1.closes, [1000], "{b1:?}");
    std::thread::sleep(Duration::from_millis(1500));
    let st = r.tick_until(3000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    for (c, before) in [(&pur, &p0), (&pms, &m0)] {
        let now = c.seen();
        assert_eq!(
            (now.enrolls, now.streams, now.tokens, now.hello_frames.len()),
            (1, 1, 1, 1),
            "reconnected after bo was removed: {now:?}"
        );
        assert!(now.closes.is_empty(), "{now:?}");
        assert_eq!(now.hellos, before.hellos);
    }

    // Add "bo" back: three ready again, the other two still on their first stream.
    add_binding(&dir, "bo", &bo.base, "BO-CODE", Some(&["fo.hotelDate.get"]));
    let b2 = bo.wait(10_000, |s| s.streams == 2);
    assert_eq!((b2.enrolls, b2.streams), (2, 2), "{b2:?}");
    assert_eq!(
        hello_ops(&b2.hello_frames[1]),
        ["fo.hotel.get.date@1", "fo.hotelDate.get@1"]
    );
    let st = r.tick_until(8000, |s| {
        s.state == ModuleState::Running && s.detail.contains("bo:")
    });
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    for c in [&pur, &pms] {
        let now = c.seen();
        assert_eq!((now.enrolls, now.streams, now.tokens), (1, 1, 1), "{now:?}");
        assert!(now.closes.is_empty(), "{now:?}");
    }
    assert!(r.stop() < Duration::from_secs(6));
}
