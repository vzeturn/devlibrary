//! The HTTP hub adapter against a fake hub: real signed requests, real release manifests
//! (the signer `rel.sh` runs), real store, swap and supervisor.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dl_agent::hub::{HubClient, Transport};
use dl_agent::identity::Identity;
use dl_agent::manifest::{Artifact, Manifest};
use dl_agent_launcher::Error;
use dl_agent_launcher::boot::{BootMarker, Recovery};
use dl_agent_launcher::bootstrap::install_embedded;
use dl_agent_launcher::maintenance::Maintenance;
use dl_agent_launcher::manifest::{PackageManifest, TrustedKeys};
use dl_agent_launcher::selfupdate::{SelfUpdate, Swap, SwapRecovery, check_and_swap};
use dl_agent_launcher::store::{FsStore, Store};
use dl_agent_launcher::supervisor::{Child, Env, Event, Policy, Probe, Runner, run_with};
use dl_agent_launcher::update::{Health, Hub, Outcome, Updater};
use dl_ed25519::SigningKey;
use dl_hash::{Digest, Sha256};

use super::{HubAdapter, Logged};
use crate::adapters::ProcessRunner;

fn key() -> SigningKey {
    SigningKey::from_seed(&[9u8; 32])
}

fn trusted() -> TrustedKeys {
    TrustedKeys::default()
        .with_key("rel-2027", key().verifying_key().as_bytes())
        .unwrap()
}

/// What `release sign` prints for one build of this machine's target.
fn release(version: &str, kind: Option<&str>, required: bool, bytes: &[u8]) -> String {
    let mut m = Manifest {
        product: "dl-agent".into(),
        channel: "canary".parse().unwrap(),
        version: version.parse().unwrap(),
        published_at: 100,
        rollout_percent: 100,
        min_version: None,
        allow_downgrade: false,
        urgent: false,
        required,
        notes: "n".into(),
        artifacts: vec![
            Artifact {
                target: "plan9-mips".into(),
                url: "https://hub.test/v1/artifacts/other".into(),
                sha256: [0; 32],
                size: 1,
            },
            Artifact {
                target: dl_agent::current_target(),
                url: format!("https://hub.test/v1/artifacts/{version}"),
                sha256: Sha256::digest(bytes),
                size: bytes.len() as u64,
            },
        ],
        kind: kind.map(str::to_string),
        key_id: String::new(),
        signature: [0; 64],
    };
    m.sign("rel-2027", &key());
    m.to_json()
}

/// Serves one manifest and one package; records the URLs asked for.
#[derive(Clone)]
struct FakeHub {
    manifest: String,
    package: Vec<u8>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeHub {
    fn new(manifest: String, package: &[u8]) -> FakeHub {
        FakeHub {
            manifest,
            package: package.to_vec(),
            seen: Arc::default(),
        }
    }
    fn adapter(&self) -> HubAdapter {
        let id = Identity::new("a-1", "t", "s", vec!["https://hub.test".into()], key());
        HubAdapter {
            client: HubClient::new(Box::new(self.clone()), id),
        }
    }
    fn downloads(&self) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|u| u.contains("/artifacts/")).count()
    }
}

impl Transport for FakeHub {
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        _: &[u8],
    ) -> Result<(u16, Vec<u8>), dl_agent::Error> {
        assert_eq!(method, "GET");
        assert!(!headers.is_empty(), "every hub request is signed");
        self.seen.lock().unwrap().push(url.to_string());
        Ok(if url.contains("/v1/releases/dl-agent/canary") {
            (200, self.manifest.clone().into_bytes())
        } else {
            (200, self.package.clone())
        })
    }
}

struct Good;
impl Health for Good {
    fn healthy(&self, _: &str) -> bool {
        true
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dl-hub-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn installed(name: &str) -> (PathBuf, FsStore) {
    let d = tmp(name);
    let mut store = FsStore::open(&d).unwrap();
    install_embedded(&mut store, "2.0.0", b"payload-old").unwrap();
    (d, store)
}

fn update(hub: &FakeHub, store: &mut FsStore) -> Result<Outcome, Error> {
    Updater {
        hub: &hub.adapter(),
        store,
        health: &Good,
        trusted: &trusted(),
        product: "dl-agent",
        kind: dl_agent_launcher::manifest::Kind::Payload,
        channel: "canary",
        last_published: 0,
    }
    .check()
}

#[test]
fn signed_release_for_this_target_is_applied() {
    let hub = FakeHub::new(
        release("2.0.1", None, false, b"payload-new"),
        b"payload-new",
    );
    let (_d, mut store) = installed("apply");
    assert_eq!(
        update(&hub, &mut store).unwrap(),
        Outcome::Applied("2.0.1".into())
    );
    assert_eq!(store.current().as_deref(), Some("2.0.1"));
    assert_eq!(
        *hub.seen.lock().unwrap(),
        [
            "https://hub.test/v1/releases/dl-agent/canary",
            "https://hub.test/v1/artifacts/2.0.1"
        ]
    );
}

#[test]
fn altered_release_fails_the_signature_and_downloads_nothing() {
    let good = release("2.0.1", None, false, b"payload-new");
    for bad in [
        good.replace("2.0.1", "2.0.9"),
        good.replace("\"published_at\": 100", "\"published_at\": 101"),
        good.replacen("\"signature\"", "\"sig\"", 1),
    ] {
        assert_ne!(bad, good);
        let hub = FakeHub::new(bad, b"payload-new");
        let (_d, mut store) = installed("sig");
        assert!(matches!(update(&hub, &mut store), Err(Error::Signature(_))));
        assert_eq!(hub.downloads(), 0);
        assert_eq!(store.current().as_deref(), Some("2.0.0"));
    }
}

#[test]
fn a_release_signed_with_another_key_is_refused() {
    let text = release("2.0.1", None, false, b"x");
    let other = TrustedKeys::default()
        .with_key(
            "rel-2027",
            SigningKey::from_seed(&[1u8; 32]).verifying_key().as_bytes(),
        )
        .unwrap();
    let target = dl_agent::current_target();
    assert!(matches!(
        PackageManifest::open(&text, &target, &other),
        Err(Error::Signature(_))
    ));
    assert!(matches!(
        PackageManifest::open(&text, &target, &TrustedKeys::default()),
        Err(Error::Signature(_))
    ));
    assert!(matches!(
        PackageManifest::open(&text, "solaris-sparc", &trusted()),
        Err(Error::Manifest(_))
    ));
}

#[test]
fn wrong_bytes_fail_the_hash_and_nothing_is_staged() {
    let hub = FakeHub::new(
        release("2.0.1", None, false, b"payload-new"),
        b"payload-NEW",
    );
    let (_d, mut store) = installed("hash");
    assert!(matches!(update(&hub, &mut store), Err(Error::Hash(_))));
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
    assert_eq!(store.versions(), ["2.0.0"]);
}

struct Clock {
    now: Rc<Cell<u64>>,
    waits: u32,
}
impl Env for Clock {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
    fn wait(&mut self, ms: u64) -> bool {
        self.now.set(self.now.get() + ms);
        self.waits += 1;
        self.waits > 60
    }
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

/// Version 2.0.1 dies on every start; anything else runs.
struct Spawner(Vec<String>);
impl Runner for Spawner {
    type C = Proc;
    fn spawn(&mut self, version: &str) -> Result<Proc, Error> {
        self.0.push(version.to_string());
        Ok(Proc(version == "2.0.1"))
    }
}

struct Healthy;
impl Probe for Healthy {
    fn healthy(&mut self, _: &str, _: u64) -> bool {
        true
    }
}

#[test]
fn update_that_fails_three_boots_is_rolled_back_and_not_reinstalled() {
    let hub = FakeHub::new(
        release("2.0.1", None, false, b"payload-new"),
        b"payload-new",
    );
    let (d, mut store) = installed("crash");
    let exe = d.join("launcher.exe");
    let adapter = hub.adapter();
    let keys = trusted();
    let mut m = Maintenance::new(
        &adapter,
        &keys,
        Swap::new(&exe),
        "dl-agent",
        "canary",
        "2.0.0",
        1_000,
        0,
    );
    m.payload_updates = true;
    let mut spawner = Spawner(Vec::new());
    let mut events = Vec::new();
    let policy = Policy {
        probe_interval_ms: 1_000,
        ..Policy::default()
    };
    let mut clock = Clock {
        now: Rc::default(),
        waits: 0,
    };
    run_with(
        &mut store,
        &BootMarker::new(&d),
        &mut spawner,
        &mut Healthy,
        &mut clock,
        &policy,
        &mut events,
        &mut Logged(m),
    )
    .unwrap();
    assert_eq!(spawner.0, ["2.0.0", "2.0.1", "2.0.1", "2.0.1", "2.0.0"]);
    assert!(events.contains(&Event::RolledBack {
        from: "2.0.1".into(),
        to: "2.0.0".into()
    }));
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
    assert!(store.is_rejected("2.0.1"));
    assert_eq!(hub.downloads(), 1, "the bad version is not fetched again");
}

#[test]
fn three_unconfirmed_launcher_starts_roll_the_payload_back_and_reject_it() {
    let (d, mut store) = installed("boots");
    store.stage("2.0.1", b"payload-new").unwrap();
    store.flip("2.0.1").unwrap();
    let marker = BootMarker::new(&d);
    for _ in 0..3 {
        assert_eq!(marker.recover(&mut store).unwrap(), Recovery::Clean);
        marker.begin("2.0.1").unwrap();
    }
    assert!(matches!(
        marker.recover(&mut store).unwrap(),
        Recovery::RolledBack { .. }
    ));
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
    assert!(FsStore::open(&d).unwrap().is_rejected("2.0.1"));
}

fn swap_once(hub: &FakeHub, swap: &Swap, enabled: bool) -> Result<SelfUpdate, Error> {
    let adapter = hub.adapter();
    check_and_swap(
        enabled,
        &adapter,
        swap,
        &trusted(),
        "2.0.0",
        "canary",
        true,
        false,
    )
}

fn exe(name: &str) -> (PathBuf, Swap) {
    let exe = tmp(name).join("launcher.exe");
    fs::write(&exe, b"old launcher").unwrap();
    let swap = Swap::new(&exe);
    (exe, swap)
}

#[test]
fn launcher_release_swaps_only_when_enabled_and_signed_required() {
    let (path, swap) = exe("required");
    let optional = FakeHub::new(
        release("2.0.1", Some("launcher"), false, b"new launcher"),
        b"new launcher",
    );
    assert!(matches!(
        swap_once(&optional, &swap, true).unwrap(),
        SelfUpdate::Skipped(_)
    ));
    assert_eq!(
        *optional.seen.lock().unwrap(),
        ["https://hub.test/v1/releases/dl-agent/canary?kind=launcher"]
    );
    let required = FakeHub::new(
        release("2.0.1", Some("launcher"), true, b"new launcher"),
        b"new launcher",
    );
    assert!(matches!(
        swap_once(&required, &swap, false).unwrap(),
        SelfUpdate::Skipped(_)
    ));
    assert!(required.seen.lock().unwrap().is_empty(), "off asks nothing");
    assert_eq!(
        swap_once(&required, &swap, true).unwrap(),
        SelfUpdate::Swapped("2.0.1".into())
    );
    assert_eq!(fs::read(&path).unwrap(), b"new launcher");
}

#[test]
fn restored_or_installed_launcher_is_not_swapped_in_again() {
    let hub = FakeHub::new(
        release("2.0.1", Some("launcher"), true, b"new launcher"),
        b"new launcher",
    );
    let (path, swap) = exe("restored");
    swap_once(&hub, &swap, true).unwrap();
    for _ in 0..3 {
        assert!(matches!(swap.recover().unwrap(), SwapRecovery::Pending(_)));
    }
    assert_eq!(swap.recover().unwrap(), SwapRecovery::RestoredPrevious);
    assert_eq!(fs::read(&path).unwrap(), b"old launcher");
    assert!(matches!(
        swap_once(&hub, &swap, true).unwrap(),
        SelfUpdate::Skipped(_)
    ));

    // A release whose exe still reports the old version must not swap on every poll.
    let (_path, swap) = exe("installed");
    swap_once(&hub, &swap, true).unwrap();
    swap.recover().unwrap();
    swap.confirm();
    assert!(swap.is_installed("2.0.1"));
    assert!(matches!(
        swap_once(&hub, &swap, true).unwrap(),
        SelfUpdate::Skipped(_)
    ));
    assert_eq!(hub.downloads(), 2);
}

#[test]
fn unreachable_hub_is_a_hub_error() {
    struct Down;
    impl Transport for Down {
        fn send(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, String)],
            _: &[u8],
        ) -> Result<(u16, Vec<u8>), dl_agent::Error> {
            Err(dl_agent::Error::Config("down".into()))
        }
    }
    let id = Identity::new("a-1", "t", "s", vec!["https://hub.test".into()], key());
    let adapter = HubAdapter {
        client: HubClient::new(Box::new(Down), id),
    };
    assert!(matches!(
        adapter.manifest(dl_agent_launcher::manifest::Kind::Payload, "canary"),
        Err(Error::Hub(_))
    ));
}

#[test]
fn spawn_drops_the_previous_process_heartbeat() {
    let d = tmp("alive");
    fs::write(d.join("payload.alive"), b"").unwrap();
    let missing = d.join("no-such-payload");
    let mut runner = ProcessRunner {
        payload_path: Box::new(move |_| missing.clone()),
        data_dir: d.clone(),
        payload_updates: false,
    };
    assert!(runner.spawn("2.0.1").is_err());
    assert!(!d.join("payload.alive").exists());
}

#[cfg(unix)]
#[test]
fn the_payload_is_told_to_leave_updates_to_the_launcher_only_when_the_flag_is_on() {
    use std::os::unix::fs::PermissionsExt;

    use dl_agent_launcher::supervisor::{Child, Runner};

    let d = tmp("updates-env");
    let exe = d.join("payload.sh");
    // Arguments are "run --data <dir>".
    fs::write(
        &exe,
        "#!/bin/sh\necho \"v=$DL_LAUNCHER_PAYLOAD_UPDATES\" > \"$3/seen\"\n",
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    for (on, want) in [(true, "v=1\n"), (false, "v=\n")] {
        let exe = exe.clone();
        let mut runner = ProcessRunner {
            payload_path: Box::new(move |_| exe.clone()),
            data_dir: d.clone(),
            payload_updates: on,
        };
        let mut child = runner.spawn("2.0.1").unwrap();
        while child.try_wait().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(fs::read_to_string(d.join("seen")).unwrap(), want);
    }
}

#[test]
fn a_fresh_heartbeat_does_not_confirm_early_and_a_stale_one_is_unhealthy() {
    use std::time::Duration;

    use dl_agent_launcher::supervisor::Probe;

    let d = tmp("probe");
    let _ = fs::remove_file(d.join("payload.alive"));
    let mut probe = crate::adapters::AliveFileProbe {
        data_dir: d.clone(),
        stale_after: Duration::from_secs(300),
        grace_ms: 15_000,
    };
    assert!(!probe.healthy("2.0.1", 5_000));
    assert!(probe.healthy("2.0.1", 15_000));
    fs::write(d.join("payload.alive"), b"").unwrap();
    assert!(!probe.healthy("2.0.1", 5_000));
    assert!(probe.healthy("2.0.1", 15_000));
    probe.stale_after = Duration::ZERO;
    std::thread::sleep(Duration::from_millis(20));
    assert!(!probe.healthy("2.0.1", 15_000));
}

/// RT-3075: the payload's rewrite of the file may leave its mtime old; the unix ms it wrote
/// into the content still vouches for it, and a stale content does not.
#[test]
fn an_old_mtime_with_a_fresh_beat_inside_is_healthy() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use dl_agent_launcher::supervisor::Probe;

    let d = tmp("probe-content");
    let path = d.join("payload.alive");
    let ms = |ago: u64| {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        (t - Duration::from_secs(ago)).as_millis().to_string()
    };
    let old = SystemTime::now() - Duration::from_secs(3600);
    let set = |content: String| {
        fs::write(&path, content).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };
    let mut probe = crate::adapters::AliveFileProbe {
        data_dir: d.clone(),
        stale_after: Duration::from_secs(300),
        grace_ms: 15_000,
    };
    set(ms(10));
    assert!(probe.healthy("2.0.1", 60_000), "fresh beat, old mtime");
    set(ms(3600));
    assert!(!probe.healthy("2.0.1", 60_000), "stale beat, old mtime");
    set(String::new());
    assert!(
        !probe.healthy("2.0.1", 60_000),
        "empty file: the mtime decides"
    );
}

fn pack() -> Vec<u8> {
    let mut w = dl_zip::ZipWriter::new(Vec::new());
    w.add_file("guides/a.txt", b"hello", dl_zip::Options::default())
        .unwrap();
    w.finish().unwrap()
}

/// Content poller over an idle inner hook, polling at t=0 (interval 0).
fn poller<'a>(
    hub: &'a HubAdapter,
    keys: &'a TrustedKeys,
    d: &std::path::Path,
) -> super::ContentPoller<'a, HubAdapter, FsStore, dl_agent_launcher::maintenance::NoHooks> {
    super::ContentPoller {
        inner: dl_agent_launcher::maintenance::NoHooks,
        hub,
        content: FsStore::open_kind(d, dl_agent_launcher::manifest::Kind::Content).unwrap(),
        trusted: keys,
        product: "dl-agent",
        channel: "canary",
        interval_ms: 0,
        last_published: 0,
        next_at: 0,
    }
}

#[test]
fn a_signed_content_pack_is_extracted_and_current_without_restarting_the_payload() {
    use dl_agent_launcher::maintenance::{Hooks, Poll};
    let zip = pack();
    let hub = FakeHub::new(release("1.2.0", Some("content"), false, &zip), &zip);
    let (d, mut store) = installed("content-ok");
    let (adapter, keys) = (hub.adapter(), trusted());
    let mut p = poller(&adapter, &keys, &d);
    assert_eq!(p.poll(&mut store, 1).unwrap(), Poll::Idle);
    assert_eq!(p.content.current().as_deref(), Some("1.2.0"));
    assert_eq!(
        fs::read(p.content.content_dir("1.2.0").join("guides/a.txt")).unwrap(),
        b"hello"
    );
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
}

#[test]
fn a_bad_signature_or_hash_content_pack_is_refused_and_nothing_changes() {
    use dl_agent_launcher::maintenance::Hooks;
    let zip = pack();
    let good = release("1.2.0", Some("content"), false, &zip);
    let tampered = [
        FakeHub::new(good.replace("1.2.0", "1.9.9"), &zip),
        FakeHub::new(good.clone(), b"not the signed bytes"),
    ];
    for (n, hub) in tampered.iter().enumerate() {
        let (d, mut store) = installed(&format!("content-bad{n}"));
        let (adapter, keys) = (hub.adapter(), trusted());
        let mut p = poller(&adapter, &keys, &d);
        assert!(p.poll(&mut store, 1).is_err());
        assert_eq!(p.content.current(), None);
        assert_eq!(store.current().as_deref(), Some("2.0.0"));
    }
}

#[test]
fn a_content_poll_waits_for_its_interval_and_a_payload_manifest_is_not_a_content_pack() {
    use dl_agent_launcher::maintenance::Hooks;
    let zip = pack();
    let (d, mut store) = installed("content-int");
    let hub = FakeHub::new(release("1.2.0", Some("content"), false, &zip), &zip);
    let (adapter, keys) = (hub.adapter(), trusted());
    let mut p = poller(&adapter, &keys, &d);
    p.next_at = 100;
    p.poll(&mut store, 99).unwrap();
    assert_eq!(hub.downloads(), 0);
    let wrong = FakeHub::new(release("1.2.0", None, false, &zip), &zip);
    let (adapter, keys) = (wrong.adapter(), trusted());
    let mut p = poller(&adapter, &keys, &d);
    assert!(p.poll(&mut store, 1).is_err());
    assert_eq!(p.content.current(), None);
}
