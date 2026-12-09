use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dl_json::{Value, json};

use super::*;
use crate::command::Outbox;
use crate::config::RemoteConfig;
use crate::pda_edge::code;
use crate::report::{Severity, Spool};
use crate::store::testdir::TestDir;
use crate::supervisor::{ModuleState, Supervisor};

const HOST: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);
const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const NAME: &str = "muine.lan.azolo.vn";

/// A LAN whose DHCP hands out `servers`; each server's answer for the name is scripted.
#[derive(Default)]
struct Fake {
    servers: Vec<Ipv4Addr>,
    answers: Vec<(Ipv4Addr, Result<Vec<Ipv4Addr>, String>)>,
    asked: Mutex<Vec<(Ipv4Addr, String)>>,
    discovery_error: Option<String>,
}

impl Resolver for Fake {
    fn servers(&self, _lan_ip: Ipv4Addr) -> Result<Vec<Ipv4Addr>, String> {
        match &self.discovery_error {
            Some(e) => Err(e.clone()),
            None => Ok(self.servers.clone()),
        }
    }

    fn lookup_a(&self, server: Ipv4Addr, name: &str) -> Result<Vec<Ipv4Addr>, String> {
        self.asked.lock().unwrap().push((server, name.into()));
        self.answers
            .iter()
            .find(|(s, _)| *s == server)
            .map_or_else(|| Err("timed out".into()), |(_, a)| a.clone())
    }
}

fn lan(answer: Result<Vec<Ipv4Addr>, String>) -> Fake {
    Fake {
        servers: vec![ROUTER],
        answers: vec![(ROUTER, answer)],
        ..Fake::default()
    }
}

fn settings() -> Settings {
    match Settings::from_config(&json!({"site": "muine", "lan_ip": "192.168.1.20"})) {
        Ok(Some(s)) => s,
        other => panic!("settings: {other:?}"),
    }
}

fn missing(p: Probe) -> (String, String) {
    assert_eq!(p.code(), Some(code::LOCAL_DNS_MISSING), "{p:?}");
    match p {
        Probe::Missing { reason, hint } => (reason, hint),
        other => panic!("not missing: {other:?}"),
    }
}

#[test]
fn ok_when_the_local_resolver_answers_the_lan_ip() {
    let r = lan(Ok(vec![HOST]));
    let p = probe(Some(&settings()), &r);
    assert_eq!(p, Probe::Ok { resolver: ROUTER });
    assert_eq!(p.code(), Some("EDGE_LOCAL_DNS_OK"));
    assert_eq!(*r.asked.lock().unwrap(), [(ROUTER, NAME.to_string())]);
}

#[test]
fn missing_when_the_resolver_has_no_record() {
    let (reason, hint) = missing(probe(Some(&settings()), &lan(Ok(vec![]))));
    assert!(reason.contains("192.168.1.1"), "{reason}");
    assert!(
        hint.contains(NAME) && hint.contains("192.168.1.20"),
        "{hint}"
    );
    assert!(hint.contains("rebinding"), "{hint}");
}

#[test]
fn missing_when_the_record_points_elsewhere_or_has_a_second_address() {
    let other = Ipv4Addr::new(192, 168, 1, 99);
    for answer in [vec![other], vec![HOST, other]] {
        let (reason, _) = missing(probe(Some(&settings()), &lan(Ok(answer))));
        assert!(reason.contains("192.168.1.99"), "{reason}");
    }
}

#[test]
fn missing_when_the_resolver_does_not_answer() {
    let (reason, _) = missing(probe(Some(&settings()), &lan(Err("timed out".into()))));
    assert!(reason.contains("timed out"), "{reason}");
}

#[test]
fn the_first_resolver_that_answers_decides() {
    let second = Ipv4Addr::new(192, 168, 1, 2);
    let r = Fake {
        servers: vec![ROUTER, second],
        answers: vec![(second, Ok(vec![HOST]))],
        ..Fake::default()
    };
    assert_eq!(probe(Some(&settings()), &r), Probe::Ok { resolver: second });

    let r = Fake {
        servers: vec![ROUTER, second],
        answers: vec![(ROUTER, Ok(vec![])), (second, Ok(vec![HOST]))],
        ..Fake::default()
    };
    missing(probe(Some(&settings()), &r));
}

#[test]
fn a_public_resolver_proves_nothing_offline_and_is_not_asked() {
    let public = Ipv4Addr::new(8, 8, 8, 8);
    let r = Fake {
        servers: vec![public],
        answers: vec![(public, Ok(vec![HOST]))],
        ..Fake::default()
    };
    let (reason, _) = missing(probe(Some(&settings()), &r));
    assert!(reason.contains("8.8.8.8"), "{reason}");
    assert!(r.asked.lock().unwrap().is_empty());
}

#[test]
fn missing_when_no_resolver_can_be_found() {
    let (reason, _) = missing(probe(Some(&settings()), &Fake::default()));
    assert!(reason.contains("no DNS server"), "{reason}");
    let r = Fake {
        discovery_error: Some("registry denied".into()),
        ..Fake::default()
    };
    let (reason, _) = missing(probe(Some(&settings()), &r));
    assert!(reason.contains("registry denied"), "{reason}");
}

#[test]
fn a_configured_resolver_replaces_discovery() {
    let s = Settings::from_config(
        &json!({"site": "muine", "lan_ip": "192.168.1.20", "resolver": "192.168.1.1"}),
    )
    .unwrap()
    .unwrap();
    let r = Fake {
        discovery_error: Some("must not be called".into()),
        answers: vec![(ROUTER, Ok(vec![HOST]))],
        ..Fake::default()
    };
    assert_eq!(probe(Some(&s), &r), Probe::Ok { resolver: ROUTER });
}

#[test]
fn disabled_when_site_or_ip_is_unset() {
    for c in [
        Value::Null,
        json!({}),
        json!({"enabled": true}),
        json!({"site": "muine"}),
        json!({"lan_ip": "192.168.1.20"}),
        json!({"site": "", "lan_ip": ""}),
    ] {
        assert_eq!(Settings::from_config(&c), Ok(None), "{c:?}");
    }
    let r = lan(Ok(vec![HOST]));
    let p = probe(None, &r);
    assert_eq!(p, Probe::Disabled);
    assert_eq!(p.code(), None);
    assert!(r.asked.lock().unwrap().is_empty());
}

#[test]
fn bad_values_are_refused_with_the_key_name() {
    for (c, key) in [
        (json!({"site": "a.b", "lan_ip": "192.168.1.20"}), "site"),
        (json!({"site": "-a", "lan_ip": "192.168.1.20"}), "site"),
        (json!({"site": "muine", "lan_ip": "router"}), "lan_ip"),
        (
            json!({"site": "muine", "lan_ip": "192.168.1.20", "resolver": "x"}),
            "resolver",
        ),
        (json!({"site": 5, "lan_ip": "192.168.1.20"}), "site"),
    ] {
        let e = Settings::from_config(&c).expect_err("refused");
        assert!(e.contains(key), "{e}");
    }
}

struct Published {
    state: ModuleState,
    detail: String,
    metric: Value,
    reports: Vec<(Severity, String, String)>,
}

/// Runs the supervised module over several probes and returns what the hub would get.
fn supervised(section: Value, resolver: Fake) -> Published {
    let d = TestDir::new("local-dns");
    let spool = Spool::in_memory();
    let mut sup = Supervisor::new(d.0.clone(), Outbox::default(), spool.clone());
    sup.add(module_with(Arc::new(resolver), Duration::from_millis(5)));
    let cfg =
        RemoteConfig::from_json(&json!({"version": 1, "body": {"modules": {"pda_edge": section}}}))
            .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !sup.statuses()[0].metrics.contains_key("local_dns") && Instant::now() < end {
        sup.tick(&cfg);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(60));
    let s = sup.statuses().remove(0);
    sup.stop_all(Duration::from_secs(1));
    let reports = spool
        .peek(10)
        .into_iter()
        .map(|r| {
            assert_eq!(r.count, 1, "reported on change only: {}", r.message);
            (r.severity, r.code, r.message)
        })
        .collect();
    Published {
        state: s.state,
        detail: s.detail,
        metric: s.metrics.get("local_dns").cloned().unwrap_or(Value::Null),
        reports,
    }
}

fn configured() -> Value {
    json!({"enabled": true, "site": "muine", "lan_ip": "192.168.1.20"})
}

#[test]
fn the_module_publishes_missing_once_with_the_fix_and_stays_running() {
    let p = supervised(configured(), lan(Ok(vec![])));
    // Not degraded: a router setting must not roll back an agent update.
    assert_eq!(p.state, ModuleState::Running);
    assert!(
        p.detail.starts_with(code::LOCAL_DNS_MISSING),
        "{}",
        p.detail
    );
    assert!(p.detail.contains("Fix:"), "{}", p.detail);
    assert_eq!(p.metric, json!("EDGE_LOCAL_DNS_MISSING"));
    assert_eq!(p.reports.len(), 1);
    assert_eq!(p.reports[0].0, Severity::Warning);
    assert_eq!(p.reports[0].1, code::LOCAL_DNS_MISSING);
    assert!(p.reports[0].2.contains("Fix:"));
}

#[test]
fn the_module_publishes_ok() {
    let p = supervised(configured(), lan(Ok(vec![HOST])));
    assert!(p.detail.starts_with(code::LOCAL_DNS_OK), "{}", p.detail);
    assert_eq!(p.metric, json!("EDGE_LOCAL_DNS_OK"));
    assert_eq!(p.reports.len(), 1);
    assert_eq!(p.reports[0].0, Severity::Info);
}

#[test]
fn the_module_reports_nothing_when_disabled() {
    let p = supervised(json!({"enabled": true}), Fake::default());
    assert_eq!(p.state, ModuleState::Running);
    assert!(p.detail.contains("disabled"), "{}", p.detail);
    assert_eq!(p.metric, json!("disabled"));
    assert!(p.reports.is_empty());
}

#[test]
fn the_module_reports_a_bad_setting() {
    let p = supervised(
        json!({"enabled": true, "site": "muine", "lan_ip": "nope"}),
        Fake::default(),
    );
    assert_eq!(p.state, ModuleState::Running);
    assert!(p.detail.contains("lan_ip"), "{}", p.detail);
    assert_eq!(p.metric, json!("disabled"));
    assert_eq!(p.reports.len(), 1);
    assert_eq!(p.reports[0].1, code::CONFIG_INVALID);
}

#[test]
fn the_module_is_opt_in() {
    let m = local_dns_module()();
    assert!(!m.enabled_by_default());
    assert_eq!(m.name(), "pda_edge");
}

/// A one-shot DNS server on loopback answering `reply(query)`.
fn dns_server(reply: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> SocketAddr {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let _ = sock.send_to(&reply(&buf[..n]), from);
        }
    });
    addr
}

/// A response to `q`: same id and question, `rcode`, one compressed record per entry.
fn response(q: &[u8], rcode: u8, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut r = q.to_vec();
    r[2] = 0x81;
    r[3] = 0x80 | rcode;
    r[7] = u8::try_from(records.len()).unwrap();
    for (kind, data) in records {
        r.extend([0xC0, 0x0C]);
        r.extend(kind.to_be_bytes());
        r.extend([0, 1, 0, 0, 0, 60]);
        r.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
        r.extend(data);
    }
    r
}

fn ask(server: SocketAddr) -> Result<Vec<Ipv4Addr>, String> {
    wire::query_a(server, NAME, Duration::from_millis(500), 1)
}

#[test]
fn wire_asks_the_name_and_reads_the_a_records() {
    let server = dns_server(|q| {
        assert!(q.ends_with(b"\x05muine\x03lan\x05azolo\x02vn\x00\x00\x01\x00\x01"));
        // A CNAME ahead of the address is skipped.
        response(q, 0, &[(5, vec![0xC0, 0x0C]), (1, vec![192, 168, 1, 20])])
    });
    assert_eq!(ask(server), Ok(vec![HOST]));
}

#[test]
fn wire_reads_nxdomain_as_no_address_and_other_errors_as_failures() {
    assert_eq!(ask(dns_server(|q| response(q, 3, &[]))), Ok(vec![]));
    let e = ask(dns_server(|q| response(q, 2, &[]))).expect_err("servfail");
    assert!(e.contains("code 2"), "{e}");
}

#[test]
fn wire_ignores_a_foreign_id_and_refuses_a_cut_packet() {
    let e = ask(dns_server(|q| {
        let mut r = response(q, 0, &[(1, vec![192, 168, 1, 20])]);
        r[0] ^= 0xFF;
        r
    }))
    .expect_err("wrong id");
    assert!(e.contains("no answer"), "{e}");
    let e = ask(dns_server(|q| {
        let mut r = response(q, 0, &[(1, vec![192, 168, 1, 20])]);
        r.truncate(r.len() - 3);
        r
    }))
    .expect_err("cut");
    assert!(e.contains("malformed"), "{e}");
}

/// Fuzz: whatever a server sends, decoding returns instead of panicking.
#[test]
fn wire_decode_survives_mangled_and_random_packets() {
    let mut query = vec![0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    query.extend_from_slice(b"\x01a\x03lan\x00\x00\x01\x00\x01");
    let good = response(&query, 0, &[(1, vec![192, 168, 1, 20])]);
    for cut in 0..good.len() {
        let _ = wire::decode(&good[..cut]);
    }
    for at in 0..good.len() {
        for byte in 0..=u8::MAX {
            let mut bad = good.clone();
            bad[at] = byte;
            let _ = wire::decode(&bad);
        }
    }
    // xorshift with a fixed seed: a failure repeats.
    let mut seed = 0x2352_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let len = (next() % 96) as usize;
        let noise: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        let _ = wire::decode(&noise);
        let mut tail = good[..12].to_vec();
        tail.extend(noise);
        let _ = wire::decode(&tail);
    }
}

#[test]
fn resolv_conf_lists_ipv4_name_servers() {
    let text = "# x\nsearch lan\nnameserver 192.168.1.1\nnameserver fe80::1\nnameserver 8.8.8.8\n";
    assert_eq!(
        system::parse_resolv_conf(text),
        [ROUTER, Ipv4Addr::new(8, 8, 8, 8)]
    );
}

#[test]
fn the_interface_holding_the_lan_ip_gives_its_dhcp_resolver_first() {
    let other = system::Interface {
        dhcp_ip: "10.0.0.5".into(),
        dhcp_servers: "10.0.0.1".into(),
        ..system::Interface::default()
    };
    let dhcp = system::Interface {
        dhcp_ip: "192.168.1.20".into(),
        dhcp_servers: "192.168.1.1".into(),
        static_servers: "8.8.8.8".into(),
        ..system::Interface::default()
    };
    assert_eq!(system::pick(&[other.clone(), dhcp], HOST), [ROUTER]);

    let fixed = system::Interface {
        static_ips: vec!["192.168.1.20".into()],
        static_servers: "192.168.1.1".into(),
        ..system::Interface::default()
    };
    assert_eq!(system::pick(&[other.clone(), fixed], HOST), [ROUTER]);

    // No interface holds the address: every advertised resolver is a candidate.
    assert_eq!(system::pick(&[other], HOST), [Ipv4Addr::new(10, 0, 0, 1)]);
}

#[test]
fn registry_server_lists_split_on_spaces_and_commas() {
    assert_eq!(
        system::parse_server_list("192.168.1.1 8.8.8.8,192.168.1.1"),
        [ROUTER, Ipv4Addr::new(8, 8, 8, 8)]
    );
    assert!(system::parse_server_list("").is_empty());
}
