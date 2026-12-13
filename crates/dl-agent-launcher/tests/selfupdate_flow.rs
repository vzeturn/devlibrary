//! Launcher self-update flow (flagged): manifest -> verify -> plan -> download -> stage -> swap.

use std::cell::RefCell;
use std::fs;

use dl_agent_launcher::Error;
use dl_agent_launcher::manifest::{Kind, PackageManifest, TrustedKeys};
use dl_agent_launcher::selfupdate::{SelfUpdate, Swap, SwapRecovery, check_and_swap};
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

fn signed(version: &str, bytes: &[u8]) -> String {
    let mut m = PackageManifest {
        product: "dl-agent".into(),
        kind: Kind::Launcher,
        channel: "stable".into(),
        version: version.into(),
        published_at: 5,
        url: "https://hub/launcher".into(),
        sha256: Sha256::digest(bytes),
        size: bytes.len() as u64,
        key_id: String::new(),
        signature: [0; 64],
    };
    m.sign("k1", &key());
    m.to_json()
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
    fn download(&self, _: &str) -> Result<Vec<u8>, Error> {
        self.calls.borrow_mut().push("download".into());
        Ok(self.body.clone())
    }
}

fn setup(name: &str) -> (std::path::PathBuf, Swap) {
    let d = std::env::temp_dir().join(format!("dl-sf-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let exe = d.join("dl-agent.exe");
    fs::write(&exe, b"old").unwrap();
    (exe.clone(), Swap::new(&exe))
}

fn hub(version: &str, body: &[u8]) -> FakeHub {
    FakeHub {
        manifest: Some(signed(version, b"new")),
        body: body.to_vec(),
        calls: RefCell::default(),
    }
}

#[test]
fn disabled_flag_touches_nothing() {
    let (exe, s) = setup("off");
    let h = hub("2.1.0", b"new");
    let r = check_and_swap(false, &h, &s, &trusted(), "2.0.0", "stable", true, false).unwrap();
    assert!(matches!(r, SelfUpdate::Skipped(_)));
    assert!(h.calls.borrow().is_empty());
    assert_eq!(fs::read(&exe).unwrap(), b"old");
}

#[test]
fn required_newer_launcher_is_swapped_and_rolls_back_if_unconfirmed() {
    let (exe, s) = setup("on");
    let h = hub("2.1.0", b"new");
    let r = check_and_swap(true, &h, &s, &trusted(), "2.0.0", "stable", true, false).unwrap();
    assert_eq!(r, SelfUpdate::Swapped("2.1.0".into()));
    assert_eq!(fs::read(&exe).unwrap(), b"new");
    for _ in 0..3 {
        assert!(matches!(s.recover().unwrap(), SwapRecovery::Pending(_)));
    }
    assert_eq!(s.recover().unwrap(), SwapRecovery::RestoredPrevious);
    assert_eq!(fs::read(&exe).unwrap(), b"old");
}

#[test]
fn guards_and_bad_inputs_leave_exe_alone() {
    let (exe, s) = setup("guards");
    let t = trusted();
    let h = hub("2.1.0", b"new");
    // not required / payload in flight / not newer: no download
    for (v, req, fl) in [
        ("2.1.0", false, false),
        ("2.1.0", true, true),
        ("2.0.0", true, false),
    ] {
        let h = hub(v, b"new");
        let r = check_and_swap(true, &h, &s, &t, "2.0.0", "stable", req, fl).unwrap();
        assert!(matches!(r, SelfUpdate::Skipped(_)));
        assert!(!h.calls.borrow().contains(&"download".to_string()));
    }
    // tampered download
    let bad = hub("2.1.0", b"evil");
    assert!(check_and_swap(true, &bad, &s, &t, "2.0.0", "stable", true, false).is_err());
    // untrusted key
    assert!(
        check_and_swap(
            true,
            &h,
            &s,
            &TrustedKeys::default(),
            "2.0.0",
            "stable",
            true,
            false
        )
        .is_err()
    );
    // wrong channel
    assert!(check_and_swap(true, &h, &s, &t, "2.0.0", "canary", true, false).is_err());
    assert_eq!(fs::read(&exe).unwrap(), b"old");
}

#[test]
fn a_launcher_release_of_another_product_is_refused() {
    let (exe, s) = setup("product");
    let mut m = PackageManifest::parse(&signed("2.1.0", b"new")).unwrap();
    m.product = "other-agent".into();
    m.sign("k1", &key());
    let h = FakeHub {
        manifest: Some(m.to_json()),
        body: b"new".to_vec(),
        calls: RefCell::default(),
    };
    let out = check_and_swap(true, &h, &s, &trusted(), "2.0.0", "stable", true, false);
    assert!(matches!(out, Err(Error::Manifest(_))), "{out:?}");
    assert_eq!(*h.calls.borrow(), ["manifest"], "nothing is downloaded");
    assert_eq!(fs::read(&exe).unwrap(), b"old");
}
