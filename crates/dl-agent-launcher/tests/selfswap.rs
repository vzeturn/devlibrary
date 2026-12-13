//! Launcher rename-swap: stage, swap, restore after unconfirmed starts (ADR 0016 decision 4).

use std::fs;
use std::path::PathBuf;

use dl_agent_launcher::manifest::{Kind, PackageManifest};
use dl_agent_launcher::selfupdate::{MAX_SWAP_ATTEMPTS, Swap, SwapRecovery};
use dl_hash::{Digest, Sha256};

fn setup(name: &str) -> (PathBuf, Swap) {
    let d = std::env::temp_dir().join(format!("dl-swap-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let exe = d.join("dl-agent.exe");
    fs::write(&exe, b"old").unwrap();
    (exe.clone(), Swap::new(&exe))
}

fn manifest(kind: Kind, bytes: &[u8]) -> PackageManifest {
    PackageManifest {
        product: "dl-agent".into(),
        kind,
        channel: "stable".into(),
        version: "2.1.0".into(),
        published_at: 1,
        url: String::new(),
        sha256: Sha256::digest(bytes),
        size: bytes.len() as u64,
        key_id: String::new(),
        signature: [0; 64],
    }
}

#[test]
fn stage_refuses_bad_bytes_and_wrong_kind_and_leaves_exe_alone() {
    let (exe, s) = setup("stage");
    assert!(
        s.stage(&manifest(Kind::Launcher, b"new"), b"tampered")
            .is_err()
    );
    assert!(s.stage(&manifest(Kind::Payload, b"new"), b"new").is_err());
    assert!(s.swap().is_err(), "nothing staged");
    assert_eq!(fs::read(&exe).unwrap(), b"old");
}

#[test]
fn swap_keeps_prev_and_confirm_clears_marker() {
    let (exe, s) = setup("swap");
    s.stage(&manifest(Kind::Launcher, b"new"), b"new").unwrap();
    assert_eq!(
        fs::read(&exe).unwrap(),
        b"old",
        "staging does not touch the exe"
    );
    s.swap().unwrap();
    assert_eq!(fs::read(&exe).unwrap(), b"new");
    assert_eq!(fs::read(exe.with_extension("exe.prev")).unwrap(), b"old");
    assert_eq!(s.recover().unwrap(), SwapRecovery::Pending(1));
    s.confirm();
    assert_eq!(s.recover().unwrap(), SwapRecovery::Clean);
    assert_eq!(fs::read(&exe).unwrap(), b"new");
}

#[test]
fn unconfirmed_new_launcher_is_rolled_back() {
    let (exe, s) = setup("rollback");
    s.stage(&manifest(Kind::Launcher, b"new"), b"new").unwrap();
    s.swap().unwrap();
    for i in 1..=MAX_SWAP_ATTEMPTS {
        assert_eq!(s.recover().unwrap(), SwapRecovery::Pending(i));
    }
    assert_eq!(s.recover().unwrap(), SwapRecovery::RestoredPrevious);
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    assert_eq!(s.recover().unwrap(), SwapRecovery::Clean, "marker cleared");
}
