//! `crypto.import-key` (RT-2112): the agent restores an escrowed tenant key only after the
//! fingerprint and a probe from the tenant's ring check out, keeps a backup of the replaced key
//! file, swaps the key in memory, and never puts the key in an answer or a log line.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use common::TempDir;
use dl_agent_arrival::agent::clock::SystemClock;
use dl_agent_arrival::agent::executor::FakeExecutor;
use dl_agent_arrival::agent::health::{self, Health, RecordingSink};
use dl_agent_arrival::agent::journal::Journal;
use dl_agent_arrival::agent::processor::{Lane, Processor};
use dl_agent_arrival::agent::secrets::{TENANT_KEY_ENTROPY, TenantKeyStore, protect, write_secret};
use dl_agent_arrival::agent::vault::LegalVault;
use dl_agent_arrival::contracts::key_vault::{self, TenantKeyVault};
use dl_agent_arrival::contracts::values::{parse_base64, to_base64};
use dl_agent_arrival::contracts::{Params, PmsRequest, PmsResponse, Status};
use dl_agent_arrival::tools::files;

const CONTEXT: &str = "tenant:demo|dek:1";

/// Every log line of this test binary (one process-wide logger, set once).
fn log() -> &'static dl_log::MemorySink {
    static MEM: OnceLock<dl_log::MemorySink> = OnceLock::new();
    MEM.get_or_init(|| {
        let mem = dl_log::MemorySink::new();
        dl_log::init(
            dl_log::Logger::builder()
                .level(dl_log::Level::Debug)
                .sink(mem.clone())
                .build(),
        );
        mem
    })
}

struct Rig {
    processor: Processor,
    sink: Arc<RecordingSink>,
    file: PathBuf,
}

fn key() -> [u8; 32] {
    dl_rand::secure_bytes::<32>().expect("random")
}

/// A processor whose key store reads `configured` or the key file in `dir` (written from
/// `current` when given).
fn rig(dir: &Path, configured: &str, current: Option<&[u8; 32]>) -> Rig {
    let _ = log();
    let file = dir.join("agent-tenant-key.bin");
    if let Some(k) = current {
        write_secret(&file, &protect(k, TENANT_KEY_ENTROPY).unwrap(), "test").unwrap();
    }
    let sink = Arc::new(RecordingSink::default());
    let health = Arc::new(Health::new(sink.clone(), health::REPORT_INTERVAL));
    let journal =
        Arc::new(Journal::open(&dir.join("idem.jsonl"), Arc::new(SystemClock)).expect("journal"));
    let keys = Arc::new(TenantKeyStore::new(configured, file.clone()).with_enroll_record(dir));
    let vault = LegalVault::new(dir.join("vault"), Arc::clone(&keys));
    let processor = Processor::new(
        FakeExecutor::new(vec![]),
        10,
        journal,
        keys,
        vault,
        health,
        5,
    );
    Rig {
        processor,
        sink,
        file,
    }
}

fn request(operation: &str, params: &[(&str, &str)]) -> PmsRequest {
    let mut parameters = Params::new();
    for (k, v) in params {
        parameters.insert(*k, Some((*v).to_string()));
    }
    PmsRequest {
        request_id: format!("{:016x}", dl_rand::u64()),
        operation: operation.into(),
        parameters,
        ..PmsRequest::default()
    }
}

/// The import request for `key`, its fingerprint and a probe `probe_key` wrapped.
fn import(key: &[u8; 32], fingerprint: &str, probe_key: &[u8; 32]) -> PmsRequest {
    let probe = TenantKeyVault::new(probe_key)
        .unwrap()
        .wrap(&[7u8; 32], CONTEXT)
        .unwrap();
    request(
        key_vault::OP_IMPORT,
        &[
            (key_vault::KEY_PARAM, &to_base64(key)),
            (key_vault::FINGERPRINT_PARAM, fingerprint),
            (key_vault::PROBE_PARAM, &to_base64(&probe)),
            (key_vault::PROBE_CONTEXT_PARAM, CONTEXT),
        ],
    )
}

fn fp(key: &[u8; 32]) -> String {
    TenantKeyVault::new(key).unwrap().fingerprint()
}

fn result(r: &PmsResponse) -> String {
    r.result_sets[0].rows[0]
        .get(key_vault::RESULT_COLUMN)
        .and_then(|v| v.as_str())
        .expect("result column")
        .to_string()
}

fn backups(file: &Path) -> Vec<PathBuf> {
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    let mut v: Vec<PathBuf> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            n.starts_with(&format!("{name}.replaced-")) && n.ends_with(".bak")
        })
        .collect();
    v.sort();
    v
}

/// Neither the answer, the health reports nor the log carry `key` (base64 or hex).
fn assert_no_key(rig: &Rig, response: &PmsResponse, key: &[u8; 32]) {
    let b64 = to_base64(key);
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let answer = format!("{response:?}");
    let reports = format!("{:?}", rig.sink.reports.lock().unwrap());
    let lines = log().contents();
    for text in [&answer, &reports, &lines] {
        assert!(!text.contains(&b64), "key base64 leaked: {text}");
        assert!(!text.contains(&hex), "key hex leaked: {text}");
    }
}

fn rejected_with(response: &PmsResponse, reason: &str) {
    assert_eq!(response.status, Status::Rejected);
    let detail = response.error.as_deref().unwrap_or("");
    assert!(detail.contains(reason), "{detail}");
}

#[test]
fn import_runs_in_the_fast_lane() {
    let dir = TempDir::new("imp");
    let old = key();
    let rig = rig(dir.path(), "", Some(&old));
    let new = key();
    assert!(key_vault::is_key_op(key_vault::OP_IMPORT));
    assert_eq!(
        rig.processor.route(&import(&new, &fp(&new), &new)),
        Lane::Fast
    );
}

#[test]
fn import_replaces_the_key_file_keeps_a_backup_and_swaps_the_key_at_once() {
    let dir = TempDir::new("imp");
    let old = key();
    let rig = rig(dir.path(), "", Some(&old));
    let old_blob = std::fs::read(&rig.file).unwrap();
    // The old key is loaded and in use before the import.
    let wrapped_old = rig.processor.handle(&request(
        key_vault::OP_WRAP,
        &[
            (key_vault::KEY_PARAM, &to_base64(&[1u8; 32])),
            (key_vault::CONTEXT_PARAM, "c"),
        ],
    ));
    assert_eq!(wrapped_old.status, Status::Ok);

    let new = key();
    let response = rig.processor.handle(&import(&new, &fp(&new), &new));

    assert_eq!(response.status, Status::Ok, "{:?}", response.error);
    assert_eq!(
        result(&response),
        format!("imported:{};previous:{}", fp(&new), fp(&old))
    );
    // The file holds the new key; the backup holds the old file byte for byte.
    let store = TenantKeyStore::new("", rig.file.clone());
    assert_eq!(store.load_existing().unwrap().unwrap(), new.to_vec());
    let saved = backups(&rig.file);
    assert_eq!(saved.len(), 1, "{saved:?}");
    let name = saved[0].file_name().unwrap().to_string_lossy().to_string();
    let stamp = name
        .trim_start_matches("agent-tenant-key.bin.replaced-")
        .trim_end_matches(".bak");
    assert!(
        stamp.len() == 14 && stamp.bytes().all(|b| b.is_ascii_digit()),
        "{name}"
    );
    assert_eq!(std::fs::read(&saved[0]).unwrap(), old_blob);
    assert!(!dir.path().join("agent-tenant-key.bin.import-tmp").exists());

    // The very next wrap/unwrap uses the new key, without a restart.
    let wrapped = rig.processor.handle(&request(
        key_vault::OP_WRAP,
        &[
            (key_vault::KEY_PARAM, &to_base64(&[2u8; 32])),
            (key_vault::CONTEXT_PARAM, "c"),
        ],
    ));
    let sealed = parse_base64(&result(&wrapped)).unwrap();
    assert_eq!(
        TenantKeyVault::new(&new)
            .unwrap()
            .unwrap(&sealed, "c")
            .unwrap(),
        vec![2u8; 32]
    );
    let probe = TenantKeyVault::new(&new)
        .unwrap()
        .wrap(&[5u8; 32], "p")
        .unwrap();
    let unwrapped = rig.processor.handle(&request(
        key_vault::OP_UNWRAP,
        &[
            (key_vault::KEY_PARAM, &to_base64(&probe)),
            (key_vault::CONTEXT_PARAM, "p"),
        ],
    ));
    assert_eq!(parse_base64(&result(&unwrapped)).unwrap(), vec![5u8; 32]);
    let stale = rig.processor.handle(&request(
        key_vault::OP_UNWRAP,
        &[
            (key_vault::KEY_PARAM, &result(&wrapped_old)),
            (key_vault::CONTEXT_PARAM, "c"),
        ],
    ));
    assert_eq!(
        stale.status,
        Status::Rejected,
        "the old key is gone from memory"
    );

    assert_no_key(&rig, &response, &new);
    assert_no_key(&rig, &response, &old);
    assert!(
        log().contents().contains(&fp(&new)),
        "the log names the new fingerprint"
    );
}

#[test]
fn a_wrong_fingerprint_is_rejected_and_nothing_changes() {
    let dir = TempDir::new("imp");
    let old = key();
    let rig = rig(dir.path(), "", Some(&old));
    let new = key();
    let response = rig.processor.handle(&import(&new, &fp(&old), &new));
    rejected_with(&response, "fingerprint-mismatch");
    assert_eq!(
        TenantKeyStore::new("", rig.file.clone())
            .load_existing()
            .unwrap()
            .unwrap(),
        old.to_vec()
    );
    assert!(backups(&rig.file).is_empty());
    assert_no_key(&rig, &response, &new);
}

#[test]
fn a_probe_the_key_does_not_unwrap_is_rejected() {
    let dir = TempDir::new("imp");
    let old = key();
    let rig = rig(dir.path(), "", Some(&old));
    let new = key();
    let response = rig.processor.handle(&import(&new, &fp(&new), &key()));
    rejected_with(&response, "probe-failed");
    // The right probe under another context fails as well.
    let mut other = import(&new, &fp(&new), &new);
    other
        .parameters
        .insert(key_vault::PROBE_CONTEXT_PARAM, Some("other".into()));
    rejected_with(&rig.processor.handle(&other), "probe-failed");
    assert_eq!(
        TenantKeyStore::new("", rig.file.clone())
            .load_existing()
            .unwrap()
            .unwrap(),
        old.to_vec()
    );
    assert!(backups(&rig.file).is_empty());
    assert_no_key(&rig, &response, &new);
}

#[test]
fn a_key_that_is_not_32_bytes_or_a_missing_parameter_is_rejected() {
    let dir = TempDir::new("imp");
    let rig = rig(dir.path(), "", Some(&key()));
    let mut short = import(&key(), "00", &key());
    short
        .parameters
        .insert(key_vault::KEY_PARAM, Some(to_base64(&[1u8; 31])));
    rejected_with(&rig.processor.handle(&short), "bad-key");
    let new = key();
    let mut missing = import(&new, &fp(&new), &new);
    missing.parameters = {
        let mut p = Params::new();
        p.insert(key_vault::KEY_PARAM, Some(to_base64(&new)));
        p
    };
    rejected_with(&rig.processor.handle(&missing), "missing-parameter");
}

#[test]
fn a_configured_key_wins_so_the_import_is_refused() {
    let dir = TempDir::new("imp");
    let configured = key();
    let rig = rig(dir.path(), &to_base64(&configured), None);
    let new = key();
    let response = rig.processor.handle(&import(&new, &fp(&new), &new));
    rejected_with(&response, "config-key-set");
    assert!(!rig.file.exists(), "no key file written");
    assert_no_key(&rig, &response, &new);
}

#[test]
fn the_same_key_is_answered_unchanged_without_a_backup() {
    let dir = TempDir::new("imp");
    let current = key();
    let rig = rig(dir.path(), "", Some(&current));
    let before = std::fs::read(&rig.file).unwrap();
    let response = rig
        .processor
        .handle(&import(&current, &fp(&current), &current));
    assert_eq!(response.status, Status::Ok, "{:?}", response.error);
    assert_eq!(result(&response), format!("unchanged:{}", fp(&current)));
    assert_eq!(std::fs::read(&rig.file).unwrap(), before);
    assert!(backups(&rig.file).is_empty());
    assert_no_key(&rig, &response, &current);
}

#[test]
fn a_second_import_keeps_both_backups() {
    let dir = TempDir::new("imp");
    let rig = rig(dir.path(), "", Some(&key()));
    let (a, b) = (key(), key());
    assert_eq!(
        rig.processor.handle(&import(&a, &fp(&a), &a)).status,
        Status::Ok
    );
    let second = rig.processor.handle(&import(&b, &fp(&b), &b));
    assert_eq!(
        result(&second),
        format!("imported:{};previous:{}", fp(&b), fp(&a))
    );
    assert_eq!(backups(&rig.file).len(), 2);
}

#[test]
fn the_enrol_record_reports_the_imported_key_for_status() {
    let dir = TempDir::new("imp");
    let old = key();
    let rig = rig(dir.path(), "", Some(&old));
    let record = dir.path().join(files::ENROLL_RECORD);
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(
        &record,
        format!(
            "{{\"agent_id\":\"a1\",\"tenant_key\":{{\"source\":\"created\",\"fingerprint\":\"{}\",\"file\":\"x\"}}}}",
            fp(&old)
        ),
    )
    .unwrap();
    let new = key();
    assert_eq!(
        rig.processor.handle(&import(&new, &fp(&new), &new)).status,
        Status::Ok
    );
    let r = files::read_record(dir.path()).expect("record");
    let k = r.get("tenant_key").expect("tenant_key");
    assert_eq!(k.get("source").and_then(|v| v.as_str()), Some("imported"));
    assert_eq!(
        k.get("fingerprint").and_then(|v| v.as_str()),
        Some(fp(&new).as_str())
    );
    assert_eq!(
        k.get("previous_fingerprint").and_then(|v| v.as_str()),
        Some(fp(&old).as_str())
    );
    assert_eq!(
        r.get("agent_id").and_then(|v| v.as_str()),
        Some("a1"),
        "the rest is kept"
    );
    let text = std::fs::read_to_string(&record).unwrap();
    assert!(!text.contains(&to_base64(&new)));
}

#[test]
fn a_key_file_that_does_not_open_is_backed_up_raw_and_replaced() {
    let dir = TempDir::new("imp");
    let rig = rig(dir.path(), "", None);
    // Corrupt (or another machine's DPAPI blob): not a 32-byte key once opened.
    let junk = b"not a sealed tenant key".to_vec();
    std::fs::write(&rig.file, &junk).unwrap();
    let new = key();
    let response = rig.processor.handle(&import(&new, &fp(&new), &new));
    assert_eq!(response.status, Status::Ok, "{:?}", response.error);
    assert_eq!(
        result(&response),
        format!("imported:{};previous:unreadable", fp(&new))
    );
    let saved = backups(&rig.file);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), junk, "raw bytes kept");
    assert_eq!(
        TenantKeyStore::new("", rig.file.clone())
            .load_existing()
            .unwrap()
            .unwrap(),
        new.to_vec()
    );
    assert!(!dir.path().join("agent-tenant-key.bin.import-tmp").exists());
    assert_no_key(&rig, &response, &new);
}
