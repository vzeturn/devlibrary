//! Supervisor hooks: swap confirm after the first healthy payload, payload update restart,
//! launcher swap exit. Fake process runner and clock; real FsStore and Swap.

use std::cell::{Cell, RefCell};
use std::fs;
use std::rc::Rc;

use dl_agent_launcher::Error;
use dl_agent_launcher::boot::BootMarker;
use dl_agent_launcher::bootstrap::install_embedded;
use dl_agent_launcher::maintenance::{ConfirmOnly, Hooks, Maintenance, Poll};
use dl_agent_launcher::manifest::{Kind, PackageManifest, TrustedKeys};
use dl_agent_launcher::selfupdate::Swap;
use dl_agent_launcher::store::{FsStore, Store};
use dl_agent_launcher::supervisor::{Child, Env, Event, Policy, Probe, Runner, run_with};
use dl_agent_launcher::update::Hub;
use dl_ed25519::SigningKey;
use dl_hash::{Digest, Sha256};

fn key() -> SigningKey {
    SigningKey::from_seed(&[9u8; 32])
}
fn trusted() -> TrustedKeys {
    TrustedKeys::default()
        .with_key("k1", key().verifying_key().as_bytes())
        .unwrap()
}
fn manifest(kind: Kind, version: &str, bytes: &[u8]) -> String {
    let mut m = PackageManifest {
        product: "dl-agent".into(),
        kind,
        channel: "stable".into(),
        version: version.into(),
        published_at: 5,
        url: format!("https://hub/{version}"),
        sha256: Sha256::digest(bytes),
        size: bytes.len() as u64,
        key_id: String::new(),
        signature: [0; 64],
    };
    m.sign("k1", &key());
    m.to_json()
}

struct FakeHub {
    payload: Option<(String, Vec<u8>)>,
    launcher: Option<(String, Vec<u8>)>,
    calls: RefCell<Vec<String>>,
}
impl Hub for FakeHub {
    fn manifest(&self, kind: Kind, _: &str) -> Result<Option<String>, Error> {
        self.calls
            .borrow_mut()
            .push(format!("manifest {}", kind.as_str()));
        let src = if kind == Kind::Payload {
            &self.payload
        } else {
            &self.launcher
        };
        Ok(src.as_ref().map(|(v, b)| manifest(kind, v, b)))
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        let both = [&self.payload, &self.launcher];
        for (v, b) in both.into_iter().flatten() {
            if url.ends_with(v.as_str()) {
                return Ok(b.clone());
            }
        }
        Err(Error::Hub("404".into()))
    }
}

struct Clock(Rc<Cell<u64>>);
impl Env for Clock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
    fn wait(&mut self, ms: u64) -> bool {
        self.0.set(self.0.get() + ms);
        self.0.get() > 10_000
    }
}
struct Alive;
impl Child for Alive {
    fn try_wait(&mut self) -> Result<Option<i32>, Error> {
        Ok(None)
    }
    fn kill(&mut self) -> Result<(), Error> {
        Ok(())
    }
}
struct Spawner(Vec<String>);
impl Runner for Spawner {
    type C = Alive;
    fn spawn(&mut self, v: &str) -> Result<Alive, Error> {
        self.0.push(v.to_string());
        Ok(Alive)
    }
}
struct Healthy;
impl Probe for Healthy {
    fn healthy(&mut self, _: &str, _: u64) -> bool {
        true
    }
}

fn setup(name: &str) -> (std::path::PathBuf, FsStore, BootMarker, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("dl-mt-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let mut store = FsStore::open(&d).unwrap();
    install_embedded(&mut store, "1.0.0", b"payload-1").unwrap();
    let exe = d.join("dl-agent.exe");
    fs::write(&exe, b"old").unwrap();
    (d.clone(), store, BootMarker::new(&d), exe)
}

fn pol() -> Policy {
    Policy {
        probe_interval_ms: 1000,
        ..Policy::default()
    }
}

#[test]
fn first_healthy_payload_confirms_the_swap() {
    let (_d, mut store, marker, exe) = setup("confirm");
    let swap = Swap::new(&exe);
    fs::write(format!("{}.swap", exe.display()), "1").unwrap();
    let mut hooks = ConfirmOnly { swap };
    let mut ev = Vec::new();
    run_with(
        &mut store,
        &marker,
        &mut Spawner(vec![]),
        &mut Healthy,
        &mut Clock(Rc::default()),
        &pol(),
        &mut ev,
        &mut hooks,
    )
    .unwrap();
    assert!(ev.contains(&Event::Confirmed("1.0.0".into())));
    assert!(!std::path::Path::new(&format!("{}.swap", exe.display())).exists());
}

#[test]
fn payload_update_restarts_child_on_new_version() {
    let (_d, mut store, marker, exe) = setup("payload");
    let hub = FakeHub {
        payload: Some(("1.1.0".into(), b"payload-2".to_vec())),
        launcher: None,
        calls: RefCell::default(),
    };
    let t = trusted();
    let mut m = Maintenance::new(
        &hub,
        &t,
        Swap::new(&exe),
        "dl-agent",
        "stable",
        "2.0.0",
        2000,
        0,
    );
    m.payload_updates = true;
    let mut sp = Spawner(vec![]);
    let mut ev = Vec::new();
    run_with(
        &mut store,
        &marker,
        &mut sp,
        &mut Healthy,
        &mut Clock(Rc::default()),
        &pol(),
        &mut ev,
        &mut m,
    )
    .unwrap();
    assert_eq!(sp.0.first().map(String::as_str), Some("1.0.0"));
    assert!(ev.contains(&Event::PayloadUpdated("1.1.0".into())));
    assert_eq!(sp.0.get(1).map(String::as_str), Some("1.1.0"));
    assert_eq!(store.current().as_deref(), Some("1.1.0"));
}

#[test]
fn launcher_swap_exits_with_error_and_marker() {
    let (_d, mut store, marker, exe) = setup("launcher");
    let hub = FakeHub {
        payload: None,
        launcher: Some(("2.0.1".into(), b"launcher-new".to_vec())),
        calls: RefCell::default(),
    };
    let t = trusted();
    let mut m = Maintenance::new(
        &hub,
        &t,
        Swap::new(&exe),
        "dl-agent",
        "stable",
        "2.0.0",
        2000,
        0,
    );
    m.launcher_updates = true;
    let mut ev = Vec::new();
    let r = run_with(
        &mut store,
        &marker,
        &mut Spawner(vec![]),
        &mut Healthy,
        &mut Clock(Rc::default()),
        &pol(),
        &mut ev,
        &mut m,
    );
    assert!(r.is_err());
    assert!(ev.contains(&Event::LauncherSwapped("2.0.1".into())));
    assert_eq!(fs::read(&exe).unwrap(), b"launcher-new");
}

#[test]
fn flags_off_never_calls_the_hub() {
    let (_d, mut store, marker, exe) = setup("off");
    let hub = FakeHub {
        payload: None,
        launcher: None,
        calls: RefCell::default(),
    };
    let t = trusted();
    let mut m = Maintenance::new(
        &hub,
        &t,
        Swap::new(&exe),
        "dl-agent",
        "stable",
        "2.0.0",
        1000,
        0,
    );
    let mut ev = Vec::new();
    run_with(
        &mut store,
        &marker,
        &mut Spawner(vec![]),
        &mut Healthy,
        &mut Clock(Rc::default()),
        &pol(),
        &mut ev,
        &mut m,
    )
    .unwrap();
    assert!(hub.calls.borrow().is_empty());
}

/// The payload manifest request fails; the launcher line answers.
struct BrokenPayload(FakeHub);
impl Hub for BrokenPayload {
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error> {
        if kind == Kind::Payload {
            return Err(Error::Hub("payload line down".into()));
        }
        self.0.manifest(kind, channel)
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.0.download(url)
    }
}

#[test]
fn a_failing_payload_check_does_not_skip_the_launcher_check() {
    for (launcher, swapped) in [
        (Some(("2.1.0".to_string(), b"new launcher".to_vec())), true),
        (None, false),
    ] {
        let (_d, mut store, _marker, exe) = setup("broken-payload");
        let hub = BrokenPayload(FakeHub {
            payload: None,
            launcher,
            calls: RefCell::default(),
        });
        let t = trusted();
        let mut m = Maintenance::new(
            &hub,
            &t,
            Swap::new(&exe),
            "dl-agent",
            "stable",
            "2.0.0",
            0,
            0,
        );
        m.payload_updates = true;
        m.launcher_updates = true;
        let out = Hooks::<FsStore>::poll(&mut m, &mut store, 1);
        if swapped {
            assert_eq!(out.unwrap(), Poll::LauncherSwapped("2.1.0".into()));
        } else {
            assert_eq!(out, Err(Error::Hub("payload line down".into())));
        }
    }
}
