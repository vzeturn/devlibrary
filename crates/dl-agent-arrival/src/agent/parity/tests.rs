use std::sync::Mutex;

use super::*;

fn rec(key: &str, t: i64) -> Record {
    Record { key: key.into(), t }
}

/// The shared vector of docs/SYNC_PARITY.md (request-tracking): records a|1 and b|2 hash the
/// lines "a|1\nb|2". The same text is hashed here without the reporter, as the cloud rule does.
const VECTOR_HEX: &str = "245736422445f08a1a0891e12f60115d86653d9c3b0a7afe09c60a4d1abab8d6";

fn sha_of(text: &str) -> String {
    dl_encoding::hex::encode(Sha256::digest(text.as_bytes()))
}

#[test]
fn checksum_follows_the_contract_rule_for_the_shared_vector() {
    let want = sha_of("a|1\nb|2");
    assert_eq!(checksum(&[rec("b", 2), rec("a", 1)]), want);
    assert_eq!(want, VECTOR_HEX);
    assert_eq!(checksum(&[rec("a", 1), rec("b", 2)]), VECTOR_HEX);
}

#[test]
fn checksum_of_nothing_is_the_hash_of_the_empty_text() {
    assert_eq!(
        checksum(&[]),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn reporter_and_contract_rule_agree_on_one_fixture() {
    // Cloud rule: records of the window (as_of - 24 h, as_of], ordered by ordinal key, lines
    // "<key>|<ms>" joined with "\n", SHA-256 lowercase hex; count and newest time alongside.
    let now = 1_800_000_000_000_i64;
    let as_of = cut_off(now);
    let fixture = [
        rec("idem-b", as_of - 1_000),
        rec("idem-a", as_of - 60_000),
        rec("idem-c", as_of - WINDOW_MS), // exactly on the lower bound: outside
        rec("idem-d", as_of + 1),         // after the cut-off: outside
        rec("Idem-z", as_of - WINDOW_MS + 1), // oldest inside; uppercase sorts first
    ];
    let item = summarize(DATA_TYPE_ARRIVALS, &fixture, as_of);
    let want = sha_of(&format!(
        "Idem-z|{}\nidem-a|{}\nidem-b|{}",
        as_of - WINDOW_MS + 1,
        as_of - 60_000,
        as_of - 1_000
    ));
    assert_eq!(item.count, 3);
    assert_eq!(item.checksum, want);
    assert_eq!(item.latest_change_at, Some(as_of - 1_000));
}

#[test]
fn cut_off_is_the_last_complete_five_minute_boundary() {
    assert_eq!(cut_off(10 * TICK_MS), 9 * TICK_MS);
    assert_eq!(cut_off(10 * TICK_MS + 1), 9 * TICK_MS);
    assert_eq!(cut_off(11 * TICK_MS - 1), 9 * TICK_MS);
}

#[test]
fn window_is_24_hours_like_the_cloud_horizon() {
    assert_eq!(WINDOW_MS, 24 * 3_600_000);
    let retention = crate::agent::journal::RETENTION_MS;
    assert!(std::hint::black_box(WINDOW_MS) < retention);
}

#[test]
fn the_default_tenant_id_is_the_cloud_n_form() {
    assert_eq!(
        tenant_n_form("0F8FAD5B-D9CB-469F-A165-70867728950E"),
        "0f8fad5bd9cb469fa16570867728950e"
    );
}

#[test]
fn operations_map_to_data_types() {
    assert_eq!(data_type_for("checkin.folio"), Some("arrivals"));
    assert_eq!(data_type_for("guest.upsert-profile"), Some("guests"));
    assert_eq!(
        data_type_for("guest.upsert-additional-name"),
        Some("guests")
    );
    assert_eq!(
        data_type_for("guest.update-by-confirmation"),
        Some("guests")
    );
    assert_eq!(data_type_for("folio.checkout"), None);
}

fn tag(dt: &str, key: &str) -> ParityTag {
    ParityTag {
        data_type: dt.into(),
        key: key.into(),
        at_ms: 5,
    }
}

#[test]
fn a_tag_must_fit_operation_and_key() {
    assert!(tag("arrivals", "k1").accepts("checkin.folio", "k1"));
    assert!(!tag("guests", "k1").accepts("checkin.folio", "k1"));
    assert!(!tag("arrivals", "k1").accepts("checkin.folio", "k2"));
    assert!(!tag("arrivals", "a|b").accepts("checkin.folio", "a|b"));
    assert!(!tag("arrivals", "a\nb").accepts("checkin.folio", "a\nb"));
    assert!(!tag("arrivals", "").accepts("checkin.folio", ""));
    let long = "k".repeat(201);
    assert!(!tag("arrivals", &long).accepts("checkin.folio", &long));
}

#[test]
fn tag_json_round_trips() {
    let t = tag("guests", "k\"1");
    let mut out = String::new();
    t.write(&mut out);
    let v = stj::parse(&out).unwrap();
    assert_eq!(ParityTag::from_json(&v).unwrap(), t);
}

fn cfg() -> HubConfig {
    HubConfig {
        hub_url: "https://hub.example.com/".into(),
        project_id: String::new(),
        key: "k e/y".into(),
        tenant_id: "awaken-da-nang".into(),
    }
}

#[test]
fn hook_path_is_hooks_sync_azolo_checkin_key() {
    assert_eq!(
        cfg().hook_url().unwrap(),
        "https://hub.example.com/hooks/sync/azolo-checkin/k%20e%2Fy"
    );
}

#[test]
fn missing_key_or_tenant_means_off() {
    let mut c = cfg();
    c.key.clear();
    assert!(!c.is_configured());
    let mut c = cfg();
    c.tenant_id = " ".into();
    assert!(!c.is_configured());
    assert!(cfg().is_configured());
    assert!(!format!("{:?}", cfg()).contains("k e/y"));
}

struct Fake {
    answers: Mutex<Vec<Result<u16, String>>>,
    seen: Mutex<Vec<(String, String)>>,
}

impl Fake {
    fn new(answers: Vec<Result<u16, String>>) -> Fake {
        Fake {
            answers: Mutex::new(answers),
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl Poster for Fake {
    fn post(&self, url: &str, body: &str) -> Result<u16, String> {
        self.seen.lock().unwrap().push((url.into(), body.into()));
        self.answers.lock().unwrap().remove(0)
    }
}

#[test]
fn the_report_has_the_contract_shape() {
    let now = 1_800_000_000_000_i64;
    let as_of = cut_off(now);
    let read = move |dt: &str| {
        Ok(if dt == "arrivals" {
            vec![rec("a", as_of - 10), rec("b", as_of - 20)]
        } else {
            Vec::new()
        })
    };
    let fake = Fake::new(vec![Ok(202)]);
    let out = report_once(
        &cfg(),
        &fake,
        now,
        &read,
        Duration::ZERO,
        &StopSignal::new(),
    );
    assert_eq!(out, Outcome::Sent);
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.ends_with("/hooks/sync/azolo-checkin/k%20e%2Fy"));
    let v = stj::parse(&seen[0].1).unwrap();
    let m = v.as_object().unwrap();
    let s = |n: &str| m.get(n).and_then(Value::as_str).unwrap().to_string();
    assert_eq!(s("tenant_id"), "awaken-da-nang");
    assert_eq!(s("module"), "checkin");
    assert_eq!(s("side"), "onprem");
    assert_eq!(s("as_of"), format_time(as_of));
    let items = m.get("items").and_then(Value::as_array).unwrap();
    assert_eq!(items.len(), 2);
    let i0 = items[0].as_object().unwrap();
    assert_eq!(
        i0.get("data_type").and_then(Value::as_str),
        Some("arrivals")
    );
    assert_eq!(i0.get("count").and_then(Value::as_i64), Some(2));
    assert_eq!(
        i0.get("checksum").and_then(Value::as_str),
        Some(sha_of(&format!("a|{}\nb|{}", as_of - 10, as_of - 20)).as_str())
    );
    let i1 = items[1].as_object().unwrap();
    assert_eq!(i1.get("data_type").and_then(Value::as_str), Some("guests"));
    assert_eq!(i1.get("count").and_then(Value::as_i64), Some(0));
    assert!(matches!(i1.get("latest_change_at"), Some(Value::Null)));
}

#[test]
fn a_failed_post_is_retried_three_times() {
    let fake = Fake::new(vec![Ok(500), Err("down".into()), Ok(503)]);
    let out = report_once(
        &cfg(),
        &fake,
        1_800_000_000_000,
        &|_| Ok(Vec::new()),
        Duration::ZERO,
        &StopSignal::new(),
    );
    assert!(matches!(out, Outcome::Failed(_)));
    assert_eq!(fake.seen.lock().unwrap().len(), 3);
}

#[test]
fn a_stop_during_a_retry_pause_returns_promptly() {
    let fake = Fake::new(vec![Ok(500), Ok(500), Ok(500)]);
    let stop = StopSignal::new();
    let stopper = stop.clone();
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        stopper.stop();
    });
    let started = std::time::Instant::now();
    let out = report_once(
        &cfg(),
        &fake,
        1_800_000_000_000,
        &|_| Ok(Vec::new()),
        Duration::from_secs(60),
        &stop,
    );
    h.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(out, Outcome::Failed(_)));
    assert_eq!(fake.seen.lock().unwrap().len(), 1);
}

#[test]
fn a_ledger_read_failure_is_an_item_error_code() {
    let fake = Fake::new(vec![Ok(202)]);
    let read = |_: &str| Err("io".to_string());
    let out = report_once(
        &cfg(),
        &fake,
        1_800_000_000_000,
        &read,
        Duration::ZERO,
        &StopSignal::new(),
    );
    assert_eq!(out, Outcome::Sent);
    assert!(
        fake.seen.lock().unwrap()[0]
            .1
            .contains("ledger_read_failed")
    );
}

#[test]
fn unconfigured_posts_nothing() {
    let fake = Fake::new(vec![]);
    let mut c = cfg();
    c.key.clear();
    let out = report_once(
        &c,
        &fake,
        0,
        &|_| Ok(Vec::new()),
        Duration::ZERO,
        &StopSignal::new(),
    );
    assert_eq!(out, Outcome::NotConfigured);
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[test]
fn the_report_carries_no_content_beyond_keys_and_times() {
    let body = report_json("t", 0, &[summarize(DATA_TYPE_GUESTS, &[], 0)]);
    assert!(!body.contains("name"));
    assert!(body.contains("\"side\":\"onprem\""));
}

/// The cloud's own fixture (azolo-checkinonline tests/MM.Arrival.Application.Tests/Saas/
/// SyncParityTests.cs:64-66, `SyncParityReportTests.Sample`): key 1001 changed at
/// 2026-12-08T09:58:12Z, cut-off 2026-12-08T10:00:00Z. The cloud keys a record by the tag's
/// `Key` and times it by the tag's `AtMs` (SyncParityCloud.cs:28,38-41), as the journal does here.
#[test]
fn the_cloud_report_fixture_reproduces() {
    let (t, as_of) = (1796723892000_i64, 1796724000000_i64);
    let item = summarize(DATA_TYPE_ARRIVALS, &[rec("1001", t)], as_of);
    assert_eq!(item.count, 1);
    assert_eq!(item.checksum, sha_of(&format!("1001|{t}")));
    let body = report_json("muinebay", as_of, &[item]);
    assert_eq!(
        body,
        format!(
            "{{\"tenant_id\":\"muinebay\",\"module\":\"checkin\",\"side\":\"onprem\",\"as_of\":\"2026-12-08T10:00:00.000Z\",\"error_code\":\"\",\"items\":[{{\"data_type\":\"arrivals\",\"count\":1,\"checksum\":\"{}\",\"latest_change_at\":\"2026-12-08T09:58:12.000Z\",\"error_code\":\"\"}}]}}",
            sha_of(&format!("1001|{t}"))
        )
    );
}
