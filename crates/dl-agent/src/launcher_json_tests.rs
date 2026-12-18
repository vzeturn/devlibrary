use super::*;
use crate::store::testdir::TestDir;

fn want(payload: bool, launcher: bool, version: u64) -> Desired {
    Desired {
        settings: Settings {
            channel: "canary".into(),
            payload_updates: payload,
            launcher_updates: launcher,
            content_updates: false,
        },
        hub_config_version: version,
    }
}

#[test]
fn rendered_text_reads_back_as_the_wish() {
    let w = want(true, false, 7);
    let text = w.render();
    assert_eq!(Settings::parse(text.as_bytes()), Ok(w.settings.clone()));
    let d = TestDir::new("lj-render");
    std::fs::write(d.0.join(LAUNCHER_JSON), &text).unwrap();
    let s = read_state(&d.0);
    assert_eq!(s.applied_version, Some(7));
    assert_eq!(s.digest.as_deref(), Some(digest(text.as_bytes()).as_str()));
    assert_eq!(s.digest.unwrap().len(), 16);
    assert_eq!(s.settings, w.settings);
    assert_eq!(s.error, None);
}

#[test]
fn an_old_hub_without_the_section_wants_nothing() {
    let body = dl_json::parse(r#"{"modules":{}}"#).unwrap();
    assert_eq!(Desired::from_body(&body, "canary", 3), None);
    let odd = dl_json::parse(r#"{"launcher":true}"#).unwrap();
    assert_eq!(Desired::from_body(&odd, "canary", 3), None);
}

#[test]
fn only_a_literal_true_turns_launcher_or_content_updates_on() {
    let body =
        dl_json::parse(r#"{"launcher":{"launcher_updates":"true","content_updates":1}}"#).unwrap();
    let d = Desired::from_body(&body, "beta", 4).unwrap();
    assert_eq!(d.settings.channel, "stable");
    assert!(d.settings.payload_updates, "fleet default");
    assert!(!d.settings.launcher_updates);
    assert!(!d.settings.content_updates);
    let on = dl_json::parse(
        r#"{"launcher":{"payload_updates":false,"launcher_updates":true,"content_updates":true}}"#,
    )
    .unwrap();
    let d = Desired::from_body(&on, "canary", 5).unwrap();
    assert!(!d.settings.payload_updates);
    assert!(d.settings.launcher_updates && d.settings.content_updates);
    assert_eq!(d.settings.channel, "canary");
}

#[test]
fn reconcile_replaces_a_file_keeps_prev_and_writes_nothing_the_second_time() {
    let d = TestDir::new("lj-reconcile");
    let old = "{\"channel\":\"canary\",\"payload_updates\":false}\n";
    std::fs::write(d.0.join(LAUNCHER_JSON), old).unwrap();
    let w = want(true, false, 8);
    let r = reconcile(&d.0, &w).unwrap();
    assert!(r.written && r.needs_restart);
    assert_eq!(
        r.before_digest.as_deref(),
        Some(digest(old.as_bytes()).as_str())
    );
    assert_eq!(
        std::fs::read_to_string(d.0.join(LAUNCHER_JSON)).unwrap(),
        w.render()
    );
    assert_eq!(
        std::fs::read_to_string(d.0.join(LAUNCHER_JSON_PREV)).unwrap(),
        old
    );
    let again = reconcile(&d.0, &w).unwrap();
    assert!(!again.written && !again.needs_restart);
    assert_eq!(
        again.before_digest.as_deref(),
        Some(r.after_digest.as_str())
    );
    // Only the hub config version moved: written, no restart.
    let bumped = reconcile(&d.0, &want(true, false, 9)).unwrap();
    assert!(bumped.written && !bumped.needs_restart);
    assert_eq!(read_state(&d.0).applied_version, Some(9));
}

#[test]
fn reconcile_creates_a_missing_file() {
    let d = TestDir::new("lj-create");
    let r = reconcile(&d.0, &want(true, false, 1)).unwrap();
    assert_eq!(r.before_digest, None);
    assert!(r.written && r.needs_restart);
    assert!(!d.0.join(LAUNCHER_JSON_PREV).exists());
}

#[test]
fn an_unwritable_dir_is_an_error_not_a_panic() {
    let d = TestDir::new("lj-unwritable");
    let not_a_dir = d.0.join("plain-file");
    std::fs::write(&not_a_dir, "x").unwrap();
    assert!(reconcile(&not_a_dir, &want(true, false, 1)).is_err());
    assert!(reconcile(&d.0.join("missing"), &want(true, false, 1)).is_err());
}

#[test]
fn a_bad_file_reports_a_parse_error_and_reads_as_all_off() {
    let d = TestDir::new("lj-bad");
    std::fs::write(d.0.join(LAUNCHER_JSON), "{\"payload_updates\":\"yes\"}").unwrap();
    let s = read_state(&d.0);
    assert!(s.present);
    assert!(s.error.unwrap().starts_with("parse:"));
    assert_eq!(s.settings, Settings::default());
    let missing = read_state(&d.0.join("nowhere"));
    assert!(!missing.present && missing.error.is_none());
}

#[test]
fn a_failed_restart_keeps_its_digest_pending_and_counted() {
    let d = TestDir::new("lj-failed");
    assert_eq!(plan_restart(&d.0, Some("aa"), 100), Ok(Restart::Go));
    restart_failed(&d.0).unwrap();
    assert!(restart_pending(&d.0));
    assert_eq!(plan_restart(&d.0, None, 110), Ok(Restart::Go), "retried");
    assert!(!restart_pending(&d.0));
    // both attempts count toward the cap
    restart_failed(&d.0).unwrap();
    assert_eq!(plan_restart(&d.0, None, 120), Ok(Restart::Go));
    assert_eq!(
        plan_restart(&d.0, Some("aa"), 130),
        Ok(Restart::Idle),
        "done once it worked"
    );
}

#[test]
fn one_restart_per_file() {
    let d = TestDir::new("lj-once");
    assert_eq!(plan_restart(&d.0, None, 100), Ok(Restart::Idle));
    assert_eq!(plan_restart(&d.0, Some("aa"), 100), Ok(Restart::Go));
    assert_eq!(plan_restart(&d.0, Some("aa"), 110), Ok(Restart::Idle));
    assert_eq!(plan_restart(&d.0, None, 120), Ok(Restart::Idle));
}

#[test]
fn the_hourly_cap_holds_and_the_wait_survives_until_it_frees() {
    let d = TestDir::new("lj-cap");
    for (i, dg) in ["a1", "a2", "a3"].iter().enumerate() {
        assert_eq!(
            plan_restart(&d.0, Some(dg), 1000 + i as u64),
            Ok(Restart::Go)
        );
    }
    assert_eq!(plan_restart(&d.0, Some("a4"), 1010), Ok(Restart::Capped));
    assert!(restart_pending(&d.0));
    assert_eq!(plan_restart(&d.0, None, 2000), Ok(Restart::Capped));
    assert_eq!(plan_restart(&d.0, None, 1000 + HOUR), Ok(Restart::Go));
    assert!(!restart_pending(&d.0));
    assert_eq!(plan_restart(&d.0, None, 1001 + HOUR), Ok(Restart::Idle));
}
