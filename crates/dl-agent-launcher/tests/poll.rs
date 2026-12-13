//! Hub poll loop (RT-3075): releases signed the way `rel.sh` signs them, applied through the
//! real store and supervisor with a fake hub, process runner and clock.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use dl_agent_launcher::Error;
use dl_agent_launcher::boot::BootMarker;
use dl_agent_launcher::manifest::{Kind, PackageManifest, TrustedKeys, current_target};
use dl_agent_launcher::poll::{POLL_INTERVAL_MS, Poller};
use dl_agent_launcher::selfupdate::Swap;
use dl_agent_launcher::store::{FsStore, Store};
use dl_agent_launcher::supervisor::{
    Child, Env, Event, NoUpdates, Policy, Polled, Probe, Runner, Updates, run_with_updates,
};
use dl_ed25519::SigningKey;
use dl_hash::{Digest, Sha256};

fn key() -> SigningKey {
    SigningKey::from_seed(&[7; 32])
}

fn trusted() -> TrustedKeys {
    TrustedKeys::default()
        .with_key("k1", key().verifying_key().as_bytes())
        .unwrap()
}

/// A release manifest produced by the real 1.x signer, as `rel.sh` publishes it.
struct Release {
    kind: &'static str,
    version: &'static str,
    at: u64,
    target: String,
    rollout: u8,
    required: bool,
}

fn release(kind: &'static str, version: &'static str, at: u64) -> Release {
    Release {
        kind,
        version,
        at,
        target: current_target(),
        rollout: 100,
        required: false,
    }
}

fn body(r: &Release) -> Vec<u8> {
    format!("{} {}", r.kind, r.version).into_bytes()
}

fn signed(r: &Release) -> String {
    let bytes = body(r);
    let product = if r.kind == "content" || r.kind == "launcher" {
        format!("dl-agent-{}", r.kind)
    } else {
        "dl-agent".into()
    };
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let kind = if r.kind.is_empty() {
        String::new()
    } else {
        format!(r#""kind":"{}","#, r.kind)
    };
    let text = format!(
        r#"{{"product":"{product}","channel":"stable","version":"{}","published_at":{},
        "rollout_percent":{},"required":{},{kind}"key_id":"k1","signature":"{}==",
        "artifacts":[{{"target":"{}","url":"https://hub/{}/{}","sha256":"{sha}","size":{}}}]}}"#,
        r.version,
        r.at,
        r.rollout,
        r.required,
        "A".repeat(86),
        r.target,
        r.kind,
        r.version,
        bytes.len(),
    );
    let mut m = dl_agent::manifest::Manifest::parse(&text).unwrap();
    m.sign("k1", &key());
    m.to_json()
}

#[derive(Default)]
struct FakeHub {
    releases: RefCell<HashMap<&'static str, String>>,
    bodies: HashMap<String, Vec<u8>>,
    asked: RefCell<Vec<&'static str>>,
    down: bool,
}

impl FakeHub {
    fn with(releases: &[Release]) -> FakeHub {
        let mut h = FakeHub::default();
        for r in releases {
            let slot = match r.kind {
                "content" => "content",
                "launcher" => "launcher",
                _ => "payload",
            };
            h.releases.borrow_mut().insert(slot, signed(r));
            h.bodies
                .insert(format!("https://hub/{}/{}", r.kind, r.version), body(r));
        }
        h
    }
}

impl dl_agent_launcher::update::Hub for FakeHub {
    fn manifest(&self, kind: Kind, _channel: &str) -> Result<Option<String>, Error> {
        self.asked.borrow_mut().push(kind.as_str());
        if self.down {
            return Err(Error::Hub("down".into()));
        }
        Ok(self.releases.borrow().get(kind.as_str()).cloned())
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.bodies
            .get(url)
            .cloned()
            .ok_or_else(|| Error::Hub(format!("404 {url}")))
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dl-poll-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn installed(data: &std::path::Path, version: &str) -> FsStore {
    let mut s = FsStore::open(data).unwrap();
    s.stage(version, b"old").unwrap();
    s.flip(version).unwrap();
    s
}

fn poller(data: &std::path::Path, hub: Option<FakeHub>) -> Poller<FakeHub> {
    Poller {
        hub,
        trusted: trusted(),
        channel: "stable".into(),
        data: data.to_path_buf(),
        swap: Some(Swap::new(&data.join("launcher.exe"))),
        launcher_version: "2.0.0".into(),
        self_update: false,
        log: |_| {},
        next_ms: 0,
    }
}

struct Clock(Rc<Cell<u64>>, u32);
impl Env for Clock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
    fn wait(&mut self, ms: u64) -> bool {
        self.0.set(self.0.get() + ms);
        self.1 = self.1.saturating_sub(1);
        self.1 == 0
    }
}

/// Versions in `crashing` exit at the first look; others run forever.
struct Procs {
    crashing: Vec<String>,
    spawned: Vec<String>,
}
struct Proc(bool);
impl Child for Proc {
    fn try_wait(&mut self) -> Result<Option<i32>, Error> {
        Ok(self.0.then_some(1))
    }
    fn kill(&mut self) -> Result<(), Error> {
        Ok(())
    }
}
impl Runner for Procs {
    type C = Proc;
    fn spawn(&mut self, version: &str) -> Result<Proc, Error> {
        self.spawned.push(version.into());
        Ok(Proc(self.crashing.contains(&version.to_string())))
    }
}

struct Healthy;
impl Probe for Healthy {
    fn healthy(&mut self, _: &str, _: u64) -> bool {
        true
    }
}

fn supervise<U: Updates<FsStore>>(
    data: &std::path::Path,
    store: &mut FsStore,
    updates: &mut U,
    crashing: &[&'static str],
    waits: u32,
) -> (Result<(), Error>, Vec<String>, Vec<Event>) {
    let mut procs = Procs {
        crashing: crashing.iter().map(|s| s.to_string()).collect(),
        spawned: vec![],
    };
    let mut events = vec![];
    let done = run_with_updates(
        store,
        &BootMarker::new(data),
        &mut procs,
        &mut Healthy,
        &mut Clock(Rc::default(), waits),
        updates,
        &Policy::default(),
        &mut events,
    );
    (done, procs.spawned, events)
}

fn listing(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn switched_off_behaves_as_without_updates() {
    let data = tmp("off");
    let mut store = installed(&data, "1.0.0");
    let plain = supervise(&data, &mut store, &mut NoUpdates, &[], 6);
    let before = listing(&data);
    let off = supervise(&data, &mut store, &mut poller(&data, None), &[], 6);
    assert_eq!((plain.1, plain.2), (off.1, off.2));
    assert_eq!(listing(&data), before, "nothing fetched or written");
}

#[test]
fn a_confirmed_payload_clears_the_launcher_swap_marker() {
    let data = tmp("confirm");
    let mut store = installed(&data, "1.0.0");
    let marker = data.join("launcher.exe.swap");
    fs::write(&marker, "1").unwrap();
    supervise(&data, &mut store, &mut poller(&data, None), &[], 3)
        .0
        .unwrap();
    assert!(!marker.exists());
}

#[test]
fn a_new_payload_and_content_are_installed_and_the_payload_restarted() {
    let data = tmp("apply");
    let mut store = installed(&data, "1.0.0");
    let zip = release("content", "1.1.0", 10);
    let mut hub = FakeHub::with(&[release("payload", "2.0.0", 10)]);
    // Content packs are zips; an unreadable one is refused without touching the payload.
    hub.releases.borrow_mut().insert("content", signed(&zip));
    hub.bodies
        .insert("https://hub/content/1.1.0".into(), body(&zip));
    let (done, spawned, events) =
        supervise(&data, &mut store, &mut poller(&data, Some(hub)), &[], 8);
    done.unwrap();
    assert_eq!(spawned, ["1.0.0", "2.0.0"]);
    assert!(events.contains(&Event::Updated("2.0.0".into())));
    assert!(events.contains(&Event::Confirmed("2.0.0".into())));
    assert_eq!(store.previous().as_deref(), Some("1.0.0"));
    assert_eq!(
        fs::read_to_string(data.join("last-published-payload")).unwrap(),
        "10"
    );
    assert_eq!(
        FsStore::open_kind(&data, Kind::Content).unwrap().current(),
        None
    );
}

#[test]
fn a_bad_update_rolls_back_and_is_not_installed_again() {
    let data = tmp("rollback");
    let mut store = installed(&data, "1.0.0");
    let hub = FakeHub::with(&[release("payload", "2.0.0", 10)]);
    let mut p = poller(&data, Some(hub));
    let (done, spawned, events) = supervise(&data, &mut store, &mut p, &["2.0.0"], 20);
    done.unwrap();
    assert!(events.contains(&Event::RolledBack {
        from: "2.0.0".into(),
        to: "1.0.0".into()
    }));
    assert_eq!(spawned.iter().filter(|v| *v == "2.0.0").count(), 3);
    assert_eq!(spawned.last().unwrap(), "1.0.0");
    // A later poll sees the same release and leaves it alone.
    assert_eq!(p.poll(&mut store, u64::MAX), Polled::Nothing);
    assert_eq!(store.current().as_deref(), Some("1.0.0"));
}

#[test]
fn a_payload_that_keeps_crashing_can_still_be_replaced() {
    let data = tmp("stuck");
    let mut store = installed(&data, "1.0.0");
    let hub = FakeHub::with(&[release("payload", "1.0.1", 10)]);
    let (done, spawned, _) = supervise(
        &data,
        &mut store,
        &mut poller(&data, Some(hub)),
        &["1.0.0"],
        12,
    );
    done.unwrap();
    assert_eq!(spawned, ["1.0.0", "1.0.0", "1.0.0", "1.0.1"]);
}

#[test]
fn polls_on_the_interval_and_survives_a_hub_outage() {
    let data = tmp("interval");
    let mut store = installed(&data, "1.0.0");
    let mut p = poller(
        &data,
        Some(FakeHub {
            down: true,
            ..FakeHub::default()
        }),
    );
    let asked = |p: &Poller<FakeHub>| p.hub.as_ref().unwrap().asked.borrow().len();
    assert_eq!(p.poll(&mut store, 5), Polled::Nothing);
    assert_eq!(asked(&p), 2, "content and payload; self-update is off");
    p.poll(&mut store, 6);
    assert_eq!(asked(&p), 2);
    p.poll(&mut store, 5 + POLL_INTERVAL_MS);
    assert_eq!(asked(&p), 4);
    assert_eq!(store.current().as_deref(), Some("1.0.0"));
}

#[test]
fn a_replayed_older_release_is_refused_after_a_restart() {
    let data = tmp("replay");
    let mut store = installed(&data, "1.0.0");
    fs::write(data.join("last-published-payload"), "50").unwrap();
    let hub = FakeHub::with(&[release("payload", "2.0.0", 10)]);
    assert_eq!(
        poller(&data, Some(hub)).poll(&mut store, 0),
        Polled::Nothing
    );
    assert_eq!(store.current().as_deref(), Some("1.0.0"));
}

#[test]
fn launcher_self_update_needs_the_flag_and_a_required_release() {
    let data = tmp("self");
    let mut store = installed(&data, "1.0.0");
    fs::write(data.join("launcher.exe"), "old").unwrap();
    let mut r = release("launcher", "2.1.0", 10);
    r.required = true;
    let mut p = poller(&data, Some(FakeHub::with(&[r])));
    assert_eq!(p.poll(&mut store, 0), Polled::Nothing);
    assert!(!p.hub.as_ref().unwrap().asked.borrow().contains(&"launcher"));
    p.self_update = true;
    assert_eq!(p.poll(&mut store, u64::MAX), Polled::Restart);
    assert_eq!(
        fs::read(data.join("launcher.exe")).unwrap(),
        b"launcher 2.1.0"
    );
}

#[test]
fn release_manifests_are_verified_and_fail_closed() {
    let good = release("content", "1.0.0", 1);
    let m = PackageManifest::open(&signed(&good), &trusted()).unwrap();
    assert_eq!((m.product.as_str(), m.kind), ("dl-agent", Kind::Content));

    let tampered = signed(&good).replace("1.0.0\"", "9.0.0\"");
    assert!(matches!(
        PackageManifest::open(&tampered, &trusted()),
        Err(Error::Signature(_))
    ));
    assert!(matches!(
        PackageManifest::open(&signed(&good), &TrustedKeys::default()),
        Err(Error::Signature(_))
    ));
    // The 1.x agent line (no kind), a staged rollout and another target are all refused.
    let line = release("", "1.0.0", 1);
    let mut staged = release("payload", "1.0.0", 1);
    staged.rollout = 10;
    let mut other = release("payload", "1.0.0", 1);
    other.target = "plan9-mips".into();
    for r in [line, staged, other] {
        assert!(matches!(
            PackageManifest::open(&signed(&r), &trusted()),
            Err(Error::Manifest(_))
        ));
    }
}

#[test]
fn embedded_keys_and_target_match_1x() {
    assert_eq!(current_target(), dl_agent::current_target());
    let b64 = dl_encoding::base64::STANDARD.encode(key().verifying_key().as_bytes());
    let keys = TrustedKeys::default()
        .with_list(&format!(" k1:{b64} "))
        .unwrap();
    PackageManifest::open(&signed(&release("payload", "1.0.0", 1)), &keys).unwrap();
    assert!(TrustedKeys::default().with_list("").unwrap().is_empty());
    assert!(TrustedKeys::default().with_list("k1").is_err());
    assert!(TrustedKeys::default().with_list("k1:AAAA").is_err());
}
