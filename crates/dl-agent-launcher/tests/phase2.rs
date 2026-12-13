//! Phase 2: boot marker, identity adoption, embedded-payload bootstrap, self-update guard,
//! content-pack store.

use std::fs;
use std::path::PathBuf;

use dl_agent_launcher::Error;
use dl_agent_launcher::boot::{BootMarker, Recovery};
use dl_agent_launcher::bootstrap::install_embedded;
use dl_agent_launcher::identity::adopt;
use dl_agent_launcher::manifest::{Kind, PackageManifest};
use dl_agent_launcher::selfupdate::{Plan, apply, plan};
use dl_agent_launcher::store::{FsStore, Store};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dl-p2-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn boot_marker_counts_attempts_and_confirm_stops_rollback() {
    let d = tmp("boot");
    let mut store = FsStore::open(&d).unwrap();
    store.stage("2.0.0", b"a").unwrap();
    store.flip("2.0.0").unwrap();
    store.stage("2.0.1", b"b").unwrap();
    store.flip("2.0.1").unwrap();
    let m = BootMarker::new(&d);
    for _ in 0..2 {
        m.begin("2.0.1").unwrap();
    }
    assert_eq!(m.recover(&mut store).unwrap(), Recovery::Clean);
    m.begin("2.0.1").unwrap();
    assert_eq!(m.read().unwrap().attempts, 3);
    assert_eq!(
        m.recover(&mut store).unwrap(),
        Recovery::RolledBack {
            from: "2.0.1".into(),
            to: "2.0.0".into()
        }
    );
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
    assert!(m.read().is_none());

    // A confirmed version is never rolled back, whatever the attempt count.
    m.begin("2.0.0").unwrap();
    m.confirm().unwrap();
    m.begin("2.0.0").unwrap(); // new unconfirmed record starts at 1
    assert_eq!(m.read().unwrap().attempts, 1);
}

#[test]
fn boot_marker_without_previous_keeps_current() {
    let d = tmp("boot-noprev");
    let mut store = FsStore::open(&d).unwrap();
    store.stage("2.0.0", b"a").unwrap();
    store.flip("2.0.0").unwrap();
    let m = BootMarker::new(&d);
    for _ in 0..3 {
        m.begin("2.0.0").unwrap();
    }
    assert_eq!(m.recover(&mut store).unwrap(), Recovery::NoPrevious);
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
}

fn seed_identity(d: &std::path::Path) -> (Vec<u8>, Vec<u8>) {
    let meta = br#"{"agent_id":"ag-1","tenant":"t1","site":"s1","hub_urls":["https://hub.example"],"extra":1}"#.to_vec();
    let key = vec![7u8; 40];
    fs::write(d.join("identity.json"), &meta).unwrap();
    fs::write(d.join("identity.key"), &key).unwrap();
    (meta, key)
}

#[test]
fn adopts_14x_identity_without_touching_it() {
    let d = tmp("adopt");
    let (meta, key) = seed_identity(&d);
    let a = adopt(&d).unwrap();
    assert_eq!(a.agent_id, "ag-1");
    assert_eq!(a.tenant, "t1");
    assert_eq!(a.site, "s1");
    assert_eq!(a.hub_urls, vec!["https://hub.example".to_string()]);
    assert_eq!(fs::read(d.join("identity.json")).unwrap(), meta);
    assert_eq!(fs::read(d.join("identity.key")).unwrap(), key);
}

#[test]
fn adoption_refuses_missing_or_partial_identity() {
    let d = tmp("adopt-none");
    assert!(matches!(adopt(&d), Err(Error::Identity(_))));
    fs::write(
        d.join("identity.json"),
        br#"{"agent_id":"a","tenant":"t","site":"s","hub_urls":["h"]}"#,
    )
    .unwrap();
    assert!(matches!(adopt(&d), Err(Error::Identity(_)))); // key missing
    fs::write(d.join("identity.key"), b"k").unwrap();
    assert!(adopt(&d).is_ok());
    fs::write(d.join("identity.json"), br#"{"agent_id":"a"}"#).unwrap();
    assert!(matches!(adopt(&d), Err(Error::Identity(_))));
}

#[test]
fn embedded_payload_installs_once() {
    let d = tmp("embed");
    let mut store = FsStore::open(&d).unwrap();
    assert_eq!(
        install_embedded(&mut store, "2.0.0", b"payload")
            .unwrap()
            .as_deref(),
        Some("2.0.0")
    );
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
    // Second start: nothing happens, even with a different embedded version.
    assert_eq!(
        install_embedded(&mut store, "2.0.1", b"other").unwrap(),
        None
    );
    assert_eq!(store.current().as_deref(), Some("2.0.0"));
}

fn launcher_manifest(version: &str) -> PackageManifest {
    PackageManifest {
        product: "dl-agent".into(),
        kind: Kind::Launcher,
        channel: "stable".into(),
        version: version.into(),
        published_at: 1,
        url: String::new(),
        sha256: [0; 32],
        size: 0,
        key_id: String::new(),
        signature: [0; 64],
    }
}

#[test]
fn launcher_self_update_is_guarded_and_disabled() {
    let m = launcher_manifest("2.1.0");
    assert_eq!(
        plan("2.0.0", &m, true, false).unwrap(),
        Plan::Eligible("2.1.0".into())
    );
    assert!(matches!(
        plan("2.0.0", &m, false, false).unwrap(),
        Plan::Skip(_)
    ));
    assert!(matches!(
        plan("2.0.0", &m, true, true).unwrap(),
        Plan::Skip(_)
    ));
    assert!(matches!(
        plan("2.1.0", &m, true, false).unwrap(),
        Plan::Skip(_)
    ));
    let mut p = m.clone();
    p.kind = Kind::Payload;
    assert!(plan("2.0.0", &p, true, false).is_err());
    assert!(apply(&m).is_err());
}

#[test]
fn launcher_crate_has_no_service_manager_dependency() {
    let toml = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    assert!(!toml.contains("dl-winsvc") && !toml.contains("dl-winos"));
}

#[test]
fn content_pack_is_extracted_flipped_and_a_traversal_name_is_refused() {
    let d = tmp("content");
    let mut store = FsStore::open_kind(&d, Kind::Content).unwrap();
    let mut w = dl_zip::ZipWriter::new(Vec::new());
    w.add_file("rules/a.json", b"{\"a\":1}", dl_zip::Options::default())
        .unwrap();
    w.add_file("b.txt", b"hello", dl_zip::Options::default())
        .unwrap();
    let zip = w.finish().unwrap();
    store.stage("1.0.0", &zip).unwrap();
    store.flip("1.0.0").unwrap();
    let dir = store.content_dir("1.0.0");
    assert_eq!(fs::read(dir.join("rules/a.json")).unwrap(), b"{\"a\":1}");
    assert_eq!(fs::read(dir.join("b.txt")).unwrap(), b"hello");
    assert_eq!(store.current().as_deref(), Some("1.0.0"));
    // The payload store of the same root is untouched.
    assert!(!d.join("current").exists());
    let mut bad = dl_zip::ZipWriter::new(Vec::new());
    bad.add_file("xx/evil.txt", b"x", dl_zip::Options::default())
        .unwrap();
    let mut bad = bad.finish().unwrap();
    // The writer refuses such a name, so patch it in (same length) as a hostile pack would.
    let pos: Vec<usize> = bad
        .windows(11)
        .enumerate()
        .filter(|(_, w)| *w == b"xx/evil.txt")
        .map(|(i, _)| i)
        .collect();
    assert!(!pos.is_empty());
    for i in pos {
        bad[i..i + 2].copy_from_slice(b"..");
    }
    assert!(store.stage("1.0.1", &bad).is_err());
    assert!(!d.join("evil.txt").exists());
}
