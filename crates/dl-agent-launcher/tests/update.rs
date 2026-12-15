//! Update flow against fakes: no hub beyond two calls, no service manager anywhere.

use std::cell::RefCell;
use std::collections::BTreeMap;

use dl_agent_launcher::Error;
use dl_agent_launcher::manifest::{Kind, PackageManifest, TrustedKeys};
use dl_agent_launcher::store::{FsStore, Store};
use dl_agent_launcher::update::{Health, Hub, Outcome, Updater};
use dl_ed25519::SigningKey;
use dl_hash::{Digest, Sha256};

fn key() -> SigningKey {
    SigningKey::from_seed(&[7u8; 32])
}

fn trusted() -> TrustedKeys {
    TrustedKeys::default()
        .with_key("k1", key().verifying_key().as_bytes())
        .unwrap()
}

fn manifest(version: &str, bytes: &[u8], at: u64) -> PackageManifest {
    let mut m = PackageManifest {
        product: "dl-agent".into(),
        kind: Kind::Payload,
        channel: "stable".into(),
        version: version.into(),
        published_at: at,
        url: format!("https://hub/{version}"),
        sha256: Sha256::digest(bytes),
        size: bytes.len() as u64,
        key_id: String::new(),
        signature: [0; 64],
    };
    m.sign("k1", &key());
    m
}

struct FakeHub {
    manifest: Option<String>,
    body: Vec<u8>,
    calls: RefCell<Vec<String>>,
}
impl Hub for FakeHub {
    fn manifest(&self, _: Kind, _: &str) -> Result<Option<String>, Error> {
        self.calls.borrow_mut().push("manifest".into());
        Ok(self.manifest.clone())
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.calls.borrow_mut().push(format!("download {url}"));
        Ok(self.body.clone())
    }
}

#[derive(Default)]
struct MemStore {
    dirs: BTreeMap<String, Vec<u8>>,
    cur: Option<String>,
    prev: Option<String>,
    rejected: Vec<String>,
}
impl Store for MemStore {
    fn reject(&mut self, v: &str) -> Result<(), Error> {
        self.rejected.push(v.into());
        Ok(())
    }
    fn is_rejected(&self, v: &str) -> bool {
        self.rejected.iter().any(|r| r == v)
    }
    fn current(&self) -> Option<String> {
        self.cur.clone()
    }
    fn previous(&self) -> Option<String> {
        self.prev.clone()
    }
    fn stage(&mut self, v: &str, b: &[u8]) -> Result<(), Error> {
        self.dirs.insert(v.into(), b.to_vec());
        Ok(())
    }
    fn flip(&mut self, v: &str) -> Result<(), Error> {
        assert!(self.dirs.contains_key(v));
        self.prev = self.cur.replace(v.into());
        Ok(())
    }
    fn rollback(&mut self) -> Result<(), Error> {
        self.cur = self.prev.take();
        Ok(())
    }
    fn prune(&mut self, keep: &[String]) -> Result<(), Error> {
        self.dirs.retain(|k, _| keep.contains(k));
        Ok(())
    }
    fn versions(&self) -> Vec<String> {
        self.dirs.keys().cloned().collect()
    }
}

struct Fixed(bool);
impl Health for Fixed {
    fn healthy(&self, _: &str) -> bool {
        self.0
    }
}

fn base() -> MemStore {
    let mut s = MemStore::default();
    s.stage("2.0.0", b"old").unwrap();
    s.flip("2.0.0").unwrap();
    s
}

fn run(hub: &FakeHub, store: &mut MemStore, healthy: bool) -> Result<Outcome, Error> {
    let t = trusted();
    let h = Fixed(healthy);
    Updater {
        hub,
        store,
        health: &h,
        trusted: &t,
        product: "dl-agent",
        kind: Kind::Payload,
        channel: "stable",
        last_published: 0,
    }
    .check()
}

#[test]
fn update_applies_with_only_hub_calls_and_keeps_two_versions() {
    let body = b"new payload".to_vec();
    let hub = FakeHub {
        manifest: Some(manifest("2.0.1", &body, 10).to_json()),
        body,
        calls: RefCell::default(),
    };
    let mut s = base();
    assert_eq!(
        run(&hub, &mut s, true).unwrap(),
        Outcome::Applied("2.0.1".into())
    );
    assert_eq!(s.current().as_deref(), Some("2.0.1"));
    assert_eq!(s.previous().as_deref(), Some("2.0.0"));
    assert_eq!(s.versions(), vec!["2.0.0", "2.0.1"]);
    // The updater's ports are Hub, Store and Health; the whole interaction is these two calls.
    assert_eq!(
        *hub.calls.borrow(),
        vec![
            "manifest".to_string(),
            "download https://hub/2.0.1".to_string()
        ]
    );
}

#[test]
fn launcher_crate_cannot_reach_the_service_manager() {
    let toml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    assert!(
        !toml.contains("dl-winsvc") && !toml.contains("dl-winos"),
        "SCM crates must not be dependencies"
    );
}

#[test]
fn bad_signature_is_rejected_and_nothing_is_downloaded() {
    let body = b"new".to_vec();
    let mut m = manifest("2.0.1", &body, 10);
    m.signature[0] ^= 1;
    let hub = FakeHub {
        manifest: Some(m.to_json()),
        body,
        calls: RefCell::default(),
    };
    let mut s = base();
    assert!(matches!(run(&hub, &mut s, true), Err(Error::Signature(_))));
    assert_eq!(s.current().as_deref(), Some("2.0.0"));
    assert_eq!(hub.calls.borrow().len(), 1);
}

#[test]
fn unknown_key_is_rejected() {
    let body = b"new".to_vec();
    let mut m = manifest("2.0.1", &body, 10);
    m.key_id = "other".into();
    let hub = FakeHub {
        manifest: Some(m.to_json()),
        body,
        calls: RefCell::default(),
    };
    assert!(matches!(
        run(&hub, &mut base(), true),
        Err(Error::Signature(_))
    ));
}

#[test]
fn tampered_download_is_rejected_before_staging() {
    let hub = FakeHub {
        manifest: Some(manifest("2.0.1", b"good", 10).to_json()),
        body: b"evil".to_vec(),
        calls: RefCell::default(),
    };
    let mut s = base();
    assert!(matches!(run(&hub, &mut s, true), Err(Error::Hash(_))));
    assert_eq!(s.versions(), vec!["2.0.0"]);
    assert_eq!(s.current().as_deref(), Some("2.0.0"));
}

#[test]
fn failed_health_check_rolls_back_and_drops_the_bad_version() {
    let body = b"broken".to_vec();
    let hub = FakeHub {
        manifest: Some(manifest("2.0.1", &body, 10).to_json()),
        body,
        calls: RefCell::default(),
    };
    let mut s = base();
    assert!(matches!(run(&hub, &mut s, false), Err(Error::Unhealthy(_))));
    assert_eq!(s.current().as_deref(), Some("2.0.0"));
    assert_eq!(s.versions(), vec!["2.0.0"]);
}

#[test]
fn same_or_older_version_is_up_to_date() {
    let hub = FakeHub {
        manifest: Some(manifest("2.0.0", b"old", 10).to_json()),
        body: vec![],
        calls: RefCell::default(),
    };
    assert_eq!(run(&hub, &mut base(), true).unwrap(), Outcome::UpToDate);
    assert_eq!(hub.calls.borrow().len(), 1);
}

#[test]
fn manifest_for_another_kind_is_refused() {
    let mut m = manifest("2.0.1", b"x", 10);
    m.kind = Kind::Content;
    m.sign("k1", &key());
    let hub = FakeHub {
        manifest: Some(m.to_json()),
        body: b"x".to_vec(),
        calls: RefCell::default(),
    };
    assert!(matches!(
        run(&hub, &mut base(), true),
        Err(Error::Manifest(_))
    ));
}

#[test]
fn fs_store_flips_and_rolls_back_atomically() {
    let dir = std::env::temp_dir().join(format!("dl-launcher-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = FsStore::open(&dir).unwrap();
    s.stage("2.0.0", b"a").unwrap();
    s.flip("2.0.0").unwrap();
    s.stage("2.0.1", b"b").unwrap();
    s.flip("2.0.1").unwrap();
    assert_eq!(
        (s.current().as_deref(), s.previous().as_deref()),
        (Some("2.0.1"), Some("2.0.0"))
    );
    assert_eq!(std::fs::read(s.payload_path("2.0.1")).unwrap(), b"b");
    s.rollback().unwrap();
    assert_eq!(
        (s.current().as_deref(), s.previous()),
        (Some("2.0.0"), None)
    );
    assert!(s.flip("9.9.9").is_err());
    assert!(s.stage("../evil", b"x").is_err());
    s.prune(&["2.0.0".to_string()]).unwrap();
    assert_eq!(s.versions(), vec!["2.0.0"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_rejected_list_is_an_error_and_is_not_overwritten() {
    let d = std::env::temp_dir().join(format!("dl-rejected-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut store = FsStore::open(&d).unwrap();
    store.reject("2.0.1").unwrap();
    let list = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with("rejected"))
        .unwrap();
    std::fs::write(&list, b"2.0.1\n\xff\n").unwrap();
    assert!(matches!(store.reject("2.0.2"), Err(Error::Store(_))));
    assert_eq!(std::fs::read(&list).unwrap(), b"2.0.1\n\xff\n");
}

#[test]
fn a_launcher_exe_is_never_staged_as_the_payload_and_not_fetched_again() {
    let mut body = b"MZ migration build ".to_vec();
    body.extend_from_slice(&dl_agent_launcher::mark::LAUNCHER_MARK);
    let hub = FakeHub {
        manifest: Some(manifest("2.0.5", &body, 10).to_json()),
        body,
        calls: RefCell::default(),
    };
    let mut s = base();
    assert!(matches!(run(&hub, &mut s, true), Err(Error::Manifest(_))));
    assert_eq!(s.current().as_deref(), Some("2.0.0"));
    assert_eq!(s.versions(), vec!["2.0.0"]);
    assert!(s.rejected.contains(&"2.0.5".to_string()));
    // Rejected: the next check does not download it again.
    assert_eq!(run(&hub, &mut s, true).unwrap(), Outcome::UpToDate);
    assert_eq!(hub.calls.borrow().len(), 3);
}
