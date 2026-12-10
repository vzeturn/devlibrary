//! The module against fake keys, firewall and network, with certificates built here.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dl_hash::{Digest, Sha256};
use dl_json::{Value, json};

use super::super::secrets::Sealer;
use super::super::{EdgeError, Layout, code};
use super::keys::{self, KeyPair, Keys};
use super::{Firewall, Net, Parts, Settings, apply, der, firewall, module_with};
use crate::command::{Command, Outbox};
use crate::config::RemoteConfig;
use crate::report::Spool;
use crate::store::testdir::TestDir;
use crate::supervisor::Supervisor;

const NAME: &str = "muine.lan.azolo.vn";
/// 2035-01-01T00:00:00Z.
const NOT_AFTER: u64 = 2_051_222_400;
const NOW: u64 = 1_800_000_000;

/// Hands out a different key on every call and remembers what it was asked to sign.
#[derive(Default)]
struct FakeKeys {
    made: AtomicU32,
    signed: Mutex<Vec<[u8; 32]>>,
}

fn key_number(n: u8) -> KeyPair {
    KeyPair {
        d: [n; 32],
        x: [n + 1; 32],
        y: [n + 2; 32],
    }
}

impl Keys for FakeKeys {
    fn generate(&self) -> Result<KeyPair, String> {
        let n = self.made.fetch_add(1, Ordering::SeqCst);
        Ok(key_number(
            u8::try_from(n).map_err(|e| e.to_string())? * 3 + 1,
        ))
    }

    fn sign(&self, _: &KeyPair, digest: &[u8; 32]) -> Result<[u8; 64], String> {
        self.signed.lock().unwrap().push(*digest);
        Ok([7; 64])
    }
}

/// Reversible, and visibly not the plain bytes.
#[derive(Debug)]
struct FakeSealer;

impl Sealer for FakeSealer {
    fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, EdgeError> {
        Ok(plain.iter().map(|b| b ^ 0x5a).collect())
    }

    fn unseal(&self, blob: &[u8]) -> Result<Vec<u8>, EdgeError> {
        self.seal(blob)
    }
}

#[derive(Default)]
struct FakeFirewall(Mutex<Vec<String>>);

impl Firewall for FakeFirewall {
    fn apply(&self, script: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(script.to_string());
        Ok(())
    }
}

struct FakeNet;

impl Net for FakeNet {
    fn lan_ip(&self) -> Result<Ipv4Addr, String> {
        Ok(Ipv4Addr::new(192, 168, 1, 20))
    }
}

/// An unsigned certificate with the parts the host reads: validity, key and DNS name.
fn certificate(key: &KeyPair, name: &str, not_after: &str, serial: u8) -> String {
    let seq = |parts: &[&[u8]]| der::tlv(0x30, parts);
    let time = |t: &str| der::tlv(0x18, &[t.as_bytes()]);
    let names = seq(&[&der::tlv(0x82, &[name.as_bytes()])]);
    let san = seq(&[
        &der::tlv(0x06, &[&[0x55, 0x1d, 0x11]]),
        &der::tlv(0x04, &[&names]),
    ]);
    let tbs = seq(&[
        &der::tlv(0xa0, &[&der::tlv(0x02, &[&[2]])]),
        &der::tlv(0x02, &[&[serial]]),
        &seq(&[]),
        &seq(&[]),
        &seq(&[&time("20250101000000Z"), &time(not_after)]),
        &seq(&[]),
        &der::spki(&key.x, &key.y),
        &der::tlv(0xa3, &[&seq(&[&san])]),
    ]);
    der::pem("CERTIFICATE", &seq(&[&tbs]))
}

fn good(key: &KeyPair, serial: u8) -> String {
    certificate(key, NAME, "20350101000000Z", serial)
}

fn ip() -> Ipv4Addr {
    Ipv4Addr::new(192, 168, 1, 20)
}

fn installed_app(layout: &Layout, settings: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(layout.app_current()).unwrap();
    let path = layout.app_current().join("appsettings.Production.json");
    std::fs::write(&path, settings).unwrap();
    path
}

fn read_json(path: &std::path::Path) -> Value {
    dl_json::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn lan_certificate_path(settings: &Value) -> Option<&str> {
    settings
        .get("Kestrel")?
        .get("Endpoints")?
        .get("Lan")?
        .get("Certificate")?
        .get("Path")?
        .as_str()
}

#[test]
fn the_key_is_made_once_and_stored_sealed() {
    let dir = TestDir::new("cert-key");
    let layout = Layout::new(&dir.0);
    let fake = FakeKeys::default();

    let first = keys::load_or_create(&layout, &fake, &FakeSealer).unwrap();
    let again = keys::load_or_create(&layout, &fake, &FakeSealer).unwrap();

    assert_eq!((first.d, first.x, first.y), (again.d, again.x, again.y));
    assert_eq!(fake.made.load(Ordering::SeqCst), 1);
    let stored = std::fs::read(layout.secrets().join("tls.key")).unwrap();
    assert_eq!(stored.len(), 96);
    assert_ne!(&stored[..32], &first.d[..]);
}

#[test]
fn a_damaged_key_file_is_an_error_and_is_not_replaced() {
    let dir = TestDir::new("cert-key-bad");
    let layout = Layout::new(&dir.0);
    std::fs::create_dir_all(layout.secrets()).unwrap();
    std::fs::write(layout.secrets().join("tls.key"), b"short").unwrap();
    let fake = FakeKeys::default();

    let error = keys::load_or_create(&layout, &fake, &FakeSealer).unwrap_err();

    assert_eq!(error.code, code::CERT_FAILED);
    assert_eq!(fake.made.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::fs::read(layout.secrets().join("tls.key")).unwrap(),
        b"short"
    );
}

#[test]
fn the_request_carries_the_name_the_key_and_the_signature() {
    let key = key_number(1);
    let info = der::request_info(NAME, &key.x, &key.y);
    let holds = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);

    assert!(holds(&info, NAME.as_bytes()));
    assert!(holds(&info, &der::spki(&key.x, &key.y)));
    assert_eq!(der::digest(&info)[..], Sha256::digest(&info)[..]);

    let text = der::request_pem(&info, &[7; 64]);
    assert!(text.starts_with("-----BEGIN CERTIFICATE REQUEST-----\n"));
    assert!(
        text.trim_end()
            .ends_with("-----END CERTIFICATE REQUEST-----")
    );
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
    let bytes = dl_encoding::base64::STANDARD.decode(&body).unwrap();
    assert!(holds(&bytes, &info));
}

#[test]
fn the_leaf_is_read_from_a_chain() {
    let key = key_number(1);
    let leaf = der::leaf(&good(&key, 1)).unwrap();

    assert_eq!(leaf.names, vec![NAME.to_string()]);
    assert_eq!(leaf.not_after, NOT_AFTER);
    assert_eq!(leaf.spki, der::spki(&key.x, &key.y));
}

#[test]
fn a_certificate_for_another_key_name_or_time_is_refused() {
    let dir = TestDir::new("cert-refused");
    let layout = Layout::new(&dir.0);
    let key = key_number(1);
    let cases = [
        (
            "not a certificate chain".to_string(),
            "not a certificate chain",
        ),
        (good(&key_number(9), 1), "another key"),
        (
            certificate(&key, "other.lan.azolo.vn", "20350101000000Z", 1),
            "another name",
        ),
        (certificate(&key, NAME, "20260101000000Z", 1), "expired"),
    ];

    for (chain, why) in cases {
        let error = apply::install(&layout, &key, NAME, &chain, NOW).unwrap_err();
        assert!(error.message.contains(why), "{}", error.message);
    }
    assert_eq!(apply::current(&layout).unwrap(), None);
}

#[test]
fn an_installed_certificate_is_applied_to_kestrel_and_other_settings_stay() {
    let dir = TestDir::new("cert-apply");
    let layout = Layout::new(&dir.0);
    let key = key_number(1);
    let chain = good(&key, 1);
    let current = apply::install(&layout, &key, NAME, &chain, NOW).unwrap();

    assert_eq!(apply::current(&layout).unwrap(), Some(current.clone()));
    assert_eq!(std::fs::read_to_string(&current.cert).unwrap(), chain);
    assert!(
        std::fs::read_to_string(&current.key)
            .unwrap()
            .contains("PRIVATE KEY")
    );
    assert!(
        !apply::ensure_config(&layout, ip(), &current).unwrap(),
        "no app yet"
    );

    let path = installed_app(&layout, "\u{feff}{\"Logging\":{\"Level\":\"Warning\"}}");
    assert!(apply::ensure_config(&layout, ip(), &current).unwrap());

    let settings = read_json(&path);
    assert!(settings.get("Logging").is_some());
    assert_eq!(
        lan_certificate_path(&settings),
        Some(current.cert.display().to_string().as_str())
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("https://192.168.1.20:443"));
    assert!(text.contains("https://127.0.0.1:443"));
    assert!(!text.contains("0.0.0.0"));
}

#[test]
fn settings_that_do_not_parse_are_left_alone() {
    let dir = TestDir::new("cert-broken-settings");
    let layout = Layout::new(&dir.0);
    let key = key_number(1);
    let current = apply::install(&layout, &key, NAME, &good(&key, 1), NOW).unwrap();
    let path = installed_app(&layout, "{ not json");

    assert!(apply::ensure_config(&layout, ip(), &current).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn a_renewal_swaps_the_files_kestrel_reads_and_keeps_only_the_previous_pair() {
    let dir = TestDir::new("cert-renew");
    let layout = Layout::new(&dir.0);
    let key = key_number(1);
    let path = installed_app(&layout, "{}");
    let mut installed = Vec::new();

    for serial in 1..=3 {
        let current = apply::install(&layout, &key, NAME, &good(&key, serial), NOW).unwrap();
        assert!(apply::ensure_config(&layout, ip(), &current).unwrap());
        assert_eq!(
            lan_certificate_path(&read_json(&path)),
            Some(current.cert.display().to_string().as_str())
        );
        installed.push(current);
    }

    assert_ne!(installed[1].cert, installed[2].cert);
    assert!(!installed[0].cert.exists() && !installed[0].key.exists());
    assert!(installed[1].cert.exists() && installed[1].key.exists());
    assert_eq!(apply::current(&layout).unwrap().as_ref(), installed.last());
}

#[test]
fn the_firewall_rule_opens_443_to_the_given_private_ranges_only() {
    let ranges: Vec<String> = firewall::PRIVATE_RANGES
        .iter()
        .map(ToString::to_string)
        .collect();

    assert_eq!(
        firewall::rule_script(&ranges),
        "$ErrorActionPreference = 'Stop'; \
         Remove-NetFirewallRule -Name 'AzoloPdaEdge443' -ErrorAction SilentlyContinue; \
         New-NetFirewallRule -Name 'AzoloPdaEdge443' \
         -DisplayName 'Azolo PDA Order (HTTPS 443, LAN only)' \
         -Direction Inbound -Action Allow -Protocol TCP -LocalPort 443 \
         -RemoteAddress 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16 | Out-Null"
    );
}

#[test]
fn only_ranges_inside_rfc_1918_are_private() {
    for ok in [
        "10.0.0.0/8",
        "172.16.5.0/24",
        "172.31.0.0/16",
        "192.168.1.0/24",
    ] {
        assert!(firewall::is_private_range(ok), "{ok}");
    }
    for bad in [
        "0.0.0.0/0",
        "10.0.0.0/7",
        "172.32.0.0/16",
        "192.168.0.0/15",
        "8.8.8.0/24",
        "192.168.1.1",
        "192.168.1.0/33",
        "Any",
    ] {
        assert!(!firewall::is_private_range(bad), "{bad}");
    }
}

#[test]
fn settings_need_a_single_label_and_private_addresses() {
    assert_eq!(Settings::from_config(&json!({})).unwrap(), None);
    let settings = Settings::from_config(&json!({"site": "Muine"}))
        .unwrap()
        .unwrap();
    assert_eq!(settings.name, NAME);
    assert_eq!(settings.ranges.len(), 3);
    for bad in [
        json!({"site": "a.b"}),
        json!({"site": "muine", "lan_ip": "8.8.8.8"}),
        json!({"site": "muine", "allow": ["0.0.0.0/0"]}),
        json!({"site": "muine", "allow": []}),
    ] {
        assert!(Settings::from_config(&bad).is_err(), "{bad:?}");
    }
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_module_reports_a_request_then_installs_the_certificate_the_hub_sends() {
    let dir = TestDir::new("cert-module");
    let fake_keys = Arc::new(FakeKeys::default());
    let fake_firewall = Arc::new(FakeFirewall::default());
    let outbox = Outbox::default();
    let mut supervisor = Supervisor::new(dir.0.clone(), outbox.clone(), Spool::in_memory());
    supervisor.add(module_with(Parts {
        keys: fake_keys.clone(),
        sealer: Arc::new(FakeSealer),
        firewall: fake_firewall.clone(),
        net: Arc::new(FakeNet),
        every: Duration::from_millis(20),
        poll: Duration::from_millis(5),
    }));
    supervisor.tick(&RemoteConfig {
        version: 1,
        body: json!({"modules": {"pda_cert": {"enabled": true, "site": "muine"}}}),
    });
    let metric = |supervisor: &Supervisor, key: &str| {
        supervisor
            .statuses()
            .into_iter()
            .find(|s| s.name == "pda_cert")?
            .metrics
            .get(key)
            .cloned()
    };

    let csr = wait_for("the request", || metric(&supervisor, "csr"));
    assert!(csr.as_str().unwrap().contains("BEGIN CERTIFICATE REQUEST"));
    assert_eq!(metric(&supervisor, "edge_name"), Some(Value::from(NAME)));
    assert_eq!(
        metric(&supervisor, "lan_ip"),
        Some(Value::from("192.168.1.20"))
    );
    assert_eq!(fake_keys.signed.lock().unwrap().len(), 1);

    let chain = good(&key_number(1), 1);
    supervisor
        .deliver(Command {
            id: "c1".into(),
            kind: "pda.cert".into(),
            module: Some("pda_cert".into()),
            args: json!({"name": (NAME), "chain_pem": (chain)}),
            expires_at: u64::MAX,
        })
        .unwrap();
    let mut results = Vec::new();
    wait_for("the command result", || {
        results.extend(outbox.take());
        (!results.is_empty()).then_some(())
    });

    assert!(results[0].ok, "{}", results[0].output);
    wait_for("the expiry metric", || {
        metric(&supervisor, "cert_not_after")
    });
    wait_for("the firewall rule", || {
        let scripts = fake_firewall.0.lock().unwrap();
        scripts.first().cloned()
    });
    supervisor.stop_all(Duration::from_secs(2));
}
