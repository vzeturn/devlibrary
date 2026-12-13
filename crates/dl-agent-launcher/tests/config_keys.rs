//! Flag config (all off by default), release key spec parsing, hub kind routing.

use dl_agent_launcher::config::{LauncherConfig, kind_query};
use dl_agent_launcher::keys::trusted_from_spec;
use dl_agent_launcher::manifest::Kind;
use dl_ed25519::SigningKey;
use dl_encoding::base64::STANDARD as B64;

#[test]
fn defaults_are_all_off() {
    let c = LauncherConfig::default();
    assert!(!c.payload_updates && !c.launcher_updates && !c.polling());
    assert!(c.launcher_required);
    assert_eq!(LauncherConfig::parse("{}").unwrap(), c);
}

#[test]
fn missing_file_is_default_and_bad_file_is_error() {
    let d = std::env::temp_dir().join(format!("dl-launcher-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    assert!(!LauncherConfig::load(&d).unwrap().polling());
    std::fs::write(d.join("launcher.json"), "{not json").unwrap();
    assert!(LauncherConfig::load(&d).is_err());
    std::fs::write(
        d.join("launcher.json"),
        r#"{"payload_updates":true,"channel":"canary","interval_s":60}"#,
    )
    .unwrap();
    let c = LauncherConfig::load(&d).unwrap();
    assert!(c.payload_updates && !c.launcher_updates && c.polling());
    assert_eq!((c.channel.as_str(), c.interval_s), ("canary", 60));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn wrong_types_and_tiny_interval_are_errors() {
    assert!(LauncherConfig::parse(r#"{"payload_updates":"yes"}"#).is_err());
    assert!(LauncherConfig::parse(r#"{"interval_s":1}"#).is_err());
    assert!(LauncherConfig::parse(r#"{"channel":3}"#).is_err());
}

#[test]
fn kind_query_matches_hub_contract() {
    assert_eq!(kind_query(Kind::Payload), None);
    assert_eq!(kind_query(Kind::Launcher), Some("launcher"));
    assert_eq!(kind_query(Kind::Content), Some("content"));
}

#[test]
fn key_spec_parses_and_rejects_malformed() {
    assert!(trusted_from_spec("").is_ok());
    let pk = SigningKey::from_seed(&[3u8; 32]).verifying_key();
    let b64 = B64.encode(pk.as_bytes());
    assert!(trusted_from_spec(&format!("rel-2026:{b64}, rel-2027:{b64}")).is_ok());
    assert!(trusted_from_spec("rel-2026").is_err());
    assert!(trusted_from_spec("rel-2026:!!!").is_err());
    assert!(trusted_from_spec(&format!("rel-2026:{}", B64.encode([1u8; 8]))).is_err());
}
