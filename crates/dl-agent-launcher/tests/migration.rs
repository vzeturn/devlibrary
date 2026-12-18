//! Migration (RT-3075, ADR 0016): the 1.4.x updater installs the launcher exe -- which carries
//! the payload -- through its normal agent_update path, and the launcher's first start installs
//! the embedded payload once.

use std::fs;

use dl_agent::manifest::Manifest;
use dl_agent::update::Installer;
use dl_agent_launcher::bootstrap::install_embedded;
use dl_agent_launcher::store::{FsStore, Store};
use dl_hash::{Digest, Sha256};

#[test]
fn a_14x_installer_installs_the_launcher_once_and_first_start_installs_the_payload() {
    let d = std::env::temp_dir().join(format!("dl-mig-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let exe = d.join("dl-agent.exe");
    fs::write(&exe, b"agent 1.4.x").unwrap();
    let launcher = b"launcher 2.0.0 with embedded payload";
    let text = format!(
        r#"{{"product":"dl-agent","channel":"stable","version":"1.4.99","published_at":1,
        "rollout_percent":100,"min_version":null,"allow_downgrade":false,"notes":"",
        "artifacts":[{{"target":"windows-x86_64","url":"https://hub.test/a","sha256":"{}","size":{}}}],
        "key_id":"k","signature":"{}"}}"#,
        dl_encoding::hex::encode(Sha256::digest(launcher)),
        launcher.len(),
        dl_encoding::base64::STANDARD.encode([0u8; 64]),
    );
    let m = Manifest::parse(&text).unwrap();
    let inst = Installer { exe: exe.clone() };
    inst.install(launcher, &m.artifacts[0]).unwrap();
    assert_eq!(fs::read(&exe).unwrap(), launcher);
    assert_eq!(
        fs::read(d.join("previous").join("dl-agent.exe")).unwrap(),
        b"agent 1.4.x"
    );

    // First launcher start: the embedded payload is installed; every later start leaves it.
    // (Data dir is separate from the exe dir: the updater's `previous/` dir would clash with
    // the store's `previous` pointer file.)
    let data = d.join("data");
    let mut store = FsStore::open(&data).unwrap();
    assert_eq!(
        install_embedded(&mut store, "1.4.99", b"payload")
            .unwrap()
            .as_deref(),
        Some("1.4.99")
    );
    assert_eq!(
        install_embedded(&mut store, "1.5.0", b"other").unwrap(),
        None
    );
    assert_eq!(store.current().as_deref(), Some("1.4.99"));
    // RT-3936: on unix the staged payload is executable (the launcher starts it as a child).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(store.payload_path("1.4.99")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "payload must be executable");
    }
    // Rolling the 1.4.x binary back stays possible (the updater's own rollback).
    inst.rollback().unwrap();
    assert_eq!(fs::read(&exe).unwrap(), b"agent 1.4.x");
}
