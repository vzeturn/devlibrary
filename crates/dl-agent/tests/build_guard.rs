//! A3: the release-profile build must fail when DL_AGENT_RELEASE_KEYS is missing or malformed.
#![allow(dead_code)]

#[path = "../build.rs"]
mod build_script;

const KEY: &str = "rel-2026:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

#[test]
fn release_without_keys_is_refused() {
    assert!(build_script::guard("release", "", false).is_err());
    assert!(build_script::guard("release", " , ", false).is_err());
}

#[test]
fn release_with_malformed_keys_is_refused() {
    assert!(build_script::guard("release", "nocolon", false).is_err());
    assert!(
        build_script::guard(
            "release",
            "dev-1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            false
        )
        .is_err()
    );
    assert!(build_script::guard("release", "rel-2026:short", false).is_err());
}

#[test]
fn release_with_valid_keys_passes() {
    assert!(build_script::guard("release", KEY, false).is_ok());
    assert!(build_script::guard("release", &format!("{KEY},{KEY}"), false).is_ok());
}

#[test]
fn debug_and_explicit_waiver_pass_without_keys() {
    assert!(build_script::guard("debug", "", false).is_ok());
    assert!(build_script::guard("release", "", true).is_ok());
}
