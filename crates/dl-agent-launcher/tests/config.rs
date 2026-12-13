//! launcher.json: everything is off unless the file says otherwise; a bad file is an error.
//! Trusted release keys parse from the build variable's format.

use std::fs;

use dl_agent_launcher::config::LauncherConfig;
use dl_agent_launcher::manifest::TrustedKeys;
use dl_ed25519::SigningKey;
use dl_encoding::base64::STANDARD as B64;

#[test]
fn defaults_are_off_and_bad_files_are_refused() {
    let d = std::env::temp_dir().join(format!("dl-cfg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    assert_eq!(LauncherConfig::load(&d).unwrap(), LauncherConfig::default());
    let file = d.join("launcher.json");
    fs::write(&file, r#"{"channel":"canary","payload_updates":true}"#).unwrap();
    let c = LauncherConfig::load(&d).unwrap();
    assert_eq!(c.channel, "canary");
    assert!(c.payload_updates && !c.launcher_updates);
    for bad in [
        "not json",
        r#"{"channel":"nightly"}"#,
        r#"{"channel":1}"#,
        r#"{"launcher_updates":"yes"}"#,
    ] {
        fs::write(&file, bad).unwrap();
        assert!(LauncherConfig::load(&d).is_err(), "{bad}");
    }
}

#[test]
fn trusted_keys_parse_from_the_build_variable_format() {
    let public = SigningKey::from_seed(&[3u8; 32]).verifying_key();
    let spec = format!("rel-2027:{}", B64.encode(public.as_bytes()));
    assert!(!TrustedKeys::from_spec(&spec).unwrap().is_empty());
    assert!(TrustedKeys::from_spec("").unwrap().is_empty());
    assert!(TrustedKeys::from_spec("rel-2027").is_err());
    assert!(TrustedKeys::from_spec("rel-2027:c2hvcnQ=").is_err());
}
