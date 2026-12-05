//! The edge over TLS (dl-tls server mode) with the dl-tls client and, as independent peers,
//! `curl` and `openssl s_client` when they are installed. The certificates are the test-only
//! ones of `crates/dl-tls/testdata` (SAN `localhost` and `127.0.0.1`).

mod common;

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::{APP, Events, SITE, app};
use dl_edge::{EdgeConfig, EdgeServer, Event, RunningServer};
use dl_tls::{Config, PrivateKey, ServerConfig, TlsStream, Verify};

const LEAF_CERT: &[u8] = include_bytes!("../../dl-tls/testdata/leaf-cert.der");
const LEAF_KEY: &[u8] = include_bytes!("../../dl-tls/testdata/leaf-key.p8.der");
const INTER_CERT: &[u8] = include_bytes!("../../dl-tls/testdata/inter-cert.der");
const ROOT_PEM: &str = include_str!("../../dl-tls/testdata/root-cert.pem");

fn tls_config() -> EdgeConfig {
    let key = PrivateKey::from_pkcs8_der(LEAF_KEY).expect("test key");
    let tls =
        ServerConfig::new(vec![LEAF_CERT.to_vec(), INTER_CERT.to_vec()], key).alpn(&[b"http/1.1"]);
    let mut cfg = EdgeConfig::new("127.0.0.1:0".parse().unwrap(), "localhost", SITE, APP, tls);
    cfg.request_timeout = Duration::from_secs(10);
    cfg
}

/// Starts the server, or returns `None` where the platform has no TLS backend (macOS, no
/// libssl) so the test is skipped with a note instead of failing.
fn start(events: &Events) -> Option<RunningServer> {
    start_with(events, tls_config())
}

fn start_with(events: &Events, cfg: EdgeConfig) -> Option<RunningServer> {
    let probe = cfg.tls.clone().unwrap();
    if let Err(dl_tls::Error::Unsupported(why)) = TlsStream::accept(&probe, io::empty()) {
        eprintln!("note: skipping, no TLS backend: {why}");
        return None;
    }
    Some(
        EdgeServer::bind(cfg)
            .unwrap()
            .handler(app)
            .observer(events.observer())
            .spawn()
            .unwrap(),
    )
}

/// Connects with the dl-tls client, presenting `sni`, and sends `request`; returns the whole
/// response (the request carries `Connection: close`).
fn fetch(addr: SocketAddr, sni: &str, request: &str) -> String {
    try_fetch(addr, sni, request).unwrap()
}

/// [`fetch`] that reports a refused connection or handshake (a server at its connection
/// limit resets new peers) instead of panicking.
fn try_fetch(addr: SocketAddr, sni: &str, request: &str) -> Result<String, String> {
    let tcp = TcpStream::connect(addr).map_err(|e| format!("connect: {e}"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let cfg = Config::new(sni).verify(Verify::None).alpn(&[b"http/1.1"]);
    let mut tls = TlsStream::connect(&cfg, tcp).map_err(|e| format!("tls handshake: {e:?}"))?;
    assert_eq!(tls.alpn_protocol(), Some(&b"http/1.1"[..]));
    tls.write_all(request.as_bytes()).unwrap();
    let mut out = Vec::new();
    // The server ends with close_notify or a reset; both end the response.
    tls.read_to_end(&mut out).ok();
    Ok(String::from_utf8(out).unwrap())
}

fn health(host: &str) -> String {
    format!("GET /edge/v1/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

#[test]
fn health_over_tls() {
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    let port = s.local_addr().port();
    let r = fetch(
        s.local_addr(),
        "localhost",
        &health(&format!("localhost:{port}")),
    );
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
    assert!(r.contains("Cache-Control: no-store\r\n"));
    assert!(r.ends_with(r#"{"ok":true,"site":"site-1"}"#), "{r}");
    s.stop().unwrap();
}

#[test]
fn keep_alive_and_large_body_over_tls() {
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    let tcp = TcpStream::connect(s.local_addr()).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut tls = TlsStream::connect(&Config::new("localhost").verify(Verify::None), tcp).unwrap();
    let body = vec![b'z'; 60_000];
    let mut req = format!(
        "POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(&body);
    tls.write_all(&req).unwrap();
    let mut got = vec![0u8; 4096];
    let n = tls.read(&mut got).unwrap();
    assert!(String::from_utf8_lossy(&got[..n]).contains(r#"{"len":60000}"#));
    tls.write_all(health("localhost").as_bytes()).unwrap();
    let mut rest = Vec::new();
    tls.read_to_end(&mut rest).ok();
    assert!(String::from_utf8_lossy(&rest).starts_with("HTTP/1.1 200 OK"));
    s.stop().unwrap();
}

#[test]
fn sni_must_equal_host() {
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    // SNI says evil.example, Host says localhost: refused although the Host alone is fine.
    let r = fetch(s.local_addr(), "evil.example", &health("localhost"));
    assert!(r.starts_with("HTTP/1.1 421 "), "{r}");
    assert!(r.contains(r#""error":"sni_mismatch""#), "{r}");
    // SNI localhost, Host evil.example: refused by the Host check.
    let r = fetch(s.local_addr(), "localhost", &health("evil.example"));
    assert!(r.starts_with("HTTP/1.1 421 "), "{r}");
    assert!(r.contains(r#""error":"host_mismatch""#), "{r}");
    // SNI is compared case-insensitively.
    let r = fetch(s.local_addr(), "LOCALHOST", &health("localhost"));
    assert!(r.starts_with("HTTP/1.1 200 "), "{r}");
    s.stop().unwrap();
}

#[test]
fn plain_http_and_junk_on_the_tls_port_fail_the_handshake_only() {
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    for junk in [
        &b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"[..],
        &[0u8; 64],
        &[0x16, 0x03, 0x01, 0xff, 0xff],
    ] {
        let mut tcp = TcpStream::connect(s.local_addr()).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        tcp.write_all(junk).ok();
        tcp.shutdown(std::net::Shutdown::Write).ok();
        let mut out = Vec::new();
        tcp.read_to_end(&mut out).ok();
        assert!(!String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"));
    }
    // The server is still fine, and the failures were reported.
    let r = fetch(s.local_addr(), "localhost", &health("localhost"));
    assert!(r.starts_with("HTTP/1.1 200 "), "{r}");
    assert!(
        events
            .all()
            .iter()
            .any(|e| matches!(e, Event::HandshakeFailed { .. }))
    );
    s.stop().unwrap();
}

/// Whether curl is built on Schannel (its `--version` lists it).
fn curl_is_schannel() -> bool {
    Command::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("Schannel"))
}

fn have(tool: &str, arg: &str) -> bool {
    let ok = Command::new(tool)
        .arg(arg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("note: skipping, {tool} is not installed");
    }
    ok
}

/// The test root CA as a file the reference clients can trust.
fn root_file(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("dl-edge-{}-{tag}-root.pem", std::process::id()));
    std::fs::write(&path, ROOT_PEM).unwrap();
    path
}

#[test]
fn curl_verifies_the_chain_and_sees_host_and_sni_rules() {
    if !have("curl", "--version") {
        return;
    }
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    let port = s.local_addr().port();
    let root = root_file("curl");
    let url = format!("https://localhost:{port}/edge/v1/health");
    let resolve = format!("localhost:{port}:127.0.0.1");
    // Schannel curl (Windows) asks for revocation status, which a test root without a CRL
    // or OCSP endpoint cannot give; the chain itself is still verified against --cacert.
    let no_revoke: &[&str] = if curl_is_schannel() {
        &["--ssl-no-revoke"]
    } else {
        &[]
    };
    let run = |extra: &[&str]| {
        let out = Command::new("curl")
            .args(["-sS", "--max-time", "20"])
            .args(no_revoke)
            .arg("--cacert")
            .arg(&root)
            .args(["--resolve", &resolve, "-w", "\n%{http_code}"])
            .args(extra)
            .arg(&url)
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (out, err) = run(&[]);
    assert_eq!(
        out, "{\"ok\":true,\"site\":\"site-1\"}\n200",
        "stderr: {err}"
    );
    let (out, _) = run(&["-H", "Host: evil.example"]);
    assert!(out.ends_with("\n421"), "{out}");
    // A browser-like preflight with Private Network Access.
    let (out, _) = run(&[
        "-X",
        "OPTIONS",
        "-i",
        "-H",
        &format!("Origin: {APP}"),
        "-H",
        "Access-Control-Request-Method: GET",
        "-H",
        "Access-Control-Request-Private-Network: true",
    ]);
    assert!(out.starts_with("HTTP/1.1 204"), "{out}");
    assert!(
        out.to_ascii_lowercase()
            .contains("access-control-allow-private-network: true"),
        "{out}"
    );
    std::fs::remove_file(root).unwrap();
    s.stop().unwrap();
}

#[test]
fn openssl_s_client_verifies_the_chain_and_sni_mismatch_is_421() {
    if !have("openssl", "version") {
        return;
    }
    let events = Events::default();
    let Some(s) = start(&events) else { return };
    let port = s.local_addr().port();
    let root = root_file("s_client");
    let s_client = |servername: &str, host: &str| -> String {
        let mut child = Command::new("openssl")
            .args([
                "s_client",
                "-connect",
                &format!("127.0.0.1:{port}"),
                "-servername",
                servername,
            ])
            .arg("-CAfile")
            .arg(&root)
            .args([
                "-verify_hostname",
                "localhost",
                "-verify_return_error",
                "-ign_eof",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(health(host).as_bytes())
            .unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(child.wait_with_output()).ok());
        let out = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("s_client finished")
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let ok = s_client("localhost", "localhost");
    assert!(ok.contains("Verify return code: 0 (ok)"), "{ok}");
    assert!(ok.contains("HTTP/1.1 200 OK"), "{ok}");
    assert!(ok.contains(r#"{"ok":true,"site":"site-1"}"#), "{ok}");
    // s_client presents SNI evil.example with a good Host; verification is irrelevant to the
    // server, so do not require it to succeed here.
    let bad = s_client_unverified(port, "evil.example", "localhost");
    assert!(bad.contains("HTTP/1.1 421 Misdirected Request"), "{bad}");
    std::fs::remove_file(root).unwrap();
    s.stop().unwrap();
}

fn s_client_unverified(port: u16, servername: &str, host: &str) -> String {
    let mut child = Command::new("openssl")
        .args([
            "s_client",
            "-connect",
            &format!("127.0.0.1:{port}"),
            "-servername",
            servername,
            "-quiet",
            "-ign_eof",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(health(host).as_bytes())
        .unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()).ok());
    let out = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("s_client finished")
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_slow_drip_handshake_is_cut_at_the_request_timeout() {
    let events = Events::default();
    let mut cfg = tls_config();
    cfg.request_timeout = Duration::from_millis(500);
    // Every single read stays far below io_timeout: only an overall deadline can end this.
    cfg.io_timeout = Duration::from_secs(30);
    cfg.max_connections = 1;
    let Some(s) = start_with(&events, cfg) else {
        return;
    };
    let addr = s.local_addr();
    let started = std::time::Instant::now();
    let mut tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    // The start of a TLS record (handshake, TLS 1.0, length 512) that never completes.
    let mut drip = vec![0x16u8, 0x03, 0x01, 0x02, 0x00].into_iter().cycle();
    let mut closed = false;
    while started.elapsed() < Duration::from_secs(10) {
        if tcp.write_all(&[drip.next().unwrap()]).is_err() {
            closed = true;
            break;
        }
        let mut b = [0u8; 64];
        match tcp.read(&mut b) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {
                closed = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(closed, "the dripping client was never cut off");
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(4),
        "cut after {took:?}, expected about the request timeout"
    );
    // The slot came back: with max_connections = 1 a real client is served. Until the
    // server has released the dripping connection's slot it resets new peers.
    let started = std::time::Instant::now();
    let r = loop {
        let r = try_fetch(addr, "localhost", &health("localhost")).unwrap_or_else(|e| e);
        if r.starts_with("HTTP/1.1 200") || started.elapsed() > Duration::from_secs(5) {
            break r;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
    assert!(
        events
            .all()
            .iter()
            .any(|e| matches!(e, Event::HandshakeFailed { .. }))
    );
    s.stop().unwrap();
}
