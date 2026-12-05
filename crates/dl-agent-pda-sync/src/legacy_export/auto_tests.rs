use std::path::{Path, PathBuf};

use super::auto::{AutoDecision, MAX_ATTEMPTS, auto_dir, decide, mark_done};

fn tmp() -> PathBuf {
    let p = std::env::temp_dir()
        .join("pda-legacy-auto-unit")
        .join(dl_uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A folder the agent recognises as the legacy PDA web app.
fn pda_app(dir: &Path) -> String {
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("web.config"), b"<configuration/>").unwrap();
    std::fs::write(dir.join("bin").join("MM.Pda.Web.dll"), b"x").unwrap();
    dir.to_string_lossy().into_owned()
}

fn work(t: &Path) -> PathBuf {
    t.join("legacy-export")
}

#[test]
fn nothing_to_do_without_a_legacy_pda_app() {
    let t = tmp();
    let other = t.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(decide(&work(&t), &[], false), AutoDecision::NoLegacy);
    assert_eq!(
        decide(&work(&t), &[other.to_string_lossy().into_owned()], false),
        AutoDecision::NoLegacy
    );
}

#[test]
fn one_legacy_app_starts_and_two_are_never_guessed() {
    let t = tmp();
    let a = pda_app(&t.join("a"));
    let b = pda_app(&t.join("b"));
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), false),
        AutoDecision::Start {
            site_root: a.clone()
        }
    );
    assert_eq!(
        decide(&work(&t), &[a, b], false),
        AutoDecision::Ambiguous(2)
    );
}

#[test]
fn a_hold_a_done_marker_and_a_running_export_stop_the_start() {
    let t = tmp();
    let a = pda_app(&t.join("a"));
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), true),
        AutoDecision::Busy
    );
    mark_done(&work(&t)).unwrap();
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), false),
        AutoDecision::ImagesPending {
            site_root: a.clone()
        },
        "committed but images not verified yet"
    );
    std::fs::write(auto_dir(&work(&t)).join("images_done"), b"verified").unwrap();
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), false),
        AutoDecision::Done
    );
    std::fs::write(auto_dir(&work(&t)).join("hold"), b"").unwrap();
    assert_eq!(
        decide(&work(&t), &[a], false),
        AutoDecision::Held,
        "a hold wins over done"
    );
}

#[test]
fn it_gives_up_after_the_attempts_and_the_operator_re_arms_by_deleting_the_counter() {
    let t = tmp();
    let a = pda_app(&t.join("a"));
    std::fs::create_dir_all(auto_dir(&work(&t))).unwrap();
    std::fs::write(
        auto_dir(&work(&t)).join("attempts"),
        MAX_ATTEMPTS.to_string(),
    )
    .unwrap();
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), false),
        AutoDecision::GaveUp
    );
    std::fs::remove_file(auto_dir(&work(&t)).join("attempts")).unwrap();
    assert_eq!(
        decide(&work(&t), std::slice::from_ref(&a), false),
        AutoDecision::Start { site_root: a }
    );
}
