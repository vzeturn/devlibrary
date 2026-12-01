//! HTTP/1.1 behaviour over plain loopback TCP. Expected statuses come from the RFCs:
//! 9110/9112 (HTTP), 6585 (429, 431), Private Network Access (WICG) and the Fetch standard
//! (CORS), not from the code under test.

mod common;

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use common::*;
use dl_edge::{EdgeServer, Event, RateLimit, Response};

#[test]
fn health_is_200_json_without_cache() {
    let s = start(plain_config());
    let r = once(&s, get("/edge/v1/health", &[]));
    assert_eq!(r.status, 200);
    assert_eq!(r.body, r#"{"ok":true,"site":"site-1"}"#);
    assert_eq!(r.header("content-type"), Some("application/json"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert!(r.header("date").is_some_and(|d| d.ends_with(" GMT")));
    assert_eq!(r.header("content-length"), Some("27"));
    assert!(r.cors_headers().is_empty(), "{:?}", r.headers);
    // Query strings do not change the route.
    assert_eq!(once(&s, get("/edge/v1/health?x=1", &[])).status, 200);
    s.stop().unwrap();
}

#[test]
fn every_response_is_no_store() {
    let s = start(plain_config());
    for raw in [
        get("/nope", &[]),
        get("/edge/v1/health", &[]),
        request("POST", "/edge/v1/health", &[], b""),
        b"GET /x HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_vec(),
    ] {
        let r = once(&s, raw);
        assert_eq!(r.header("cache-control"), Some("no-store"), "{r:?}");
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    }
    s.stop().unwrap();
}

#[test]
fn head_has_length_but_no_body_and_other_methods_are_405() {
    let s = start(plain_config());
    let mut c = Client::connect(s.local_addr());
    c.send(request("HEAD", "/edge/v1/health", &[], b""));
    let r = c.reply_for(true).unwrap();
    assert_eq!((r.status, r.header("content-length")), (200, Some("27")));
    // Nothing follows the head: the next response on the connection parses cleanly.
    c.send(get("/edge/v1/health", &[]));
    assert_eq!(c.reply().unwrap().status, 200);
    let r = once(&s, request("POST", "/edge/v1/health", &[], b"x"));
    assert_eq!((r.status, r.header("allow")), (405, Some("GET, HEAD")));
    s.stop().unwrap();
}

#[test]
fn handler_serves_other_routes_and_default_is_404() {
    let s = start(plain_config());
    let r = once(&s, get("/query?a=b%20c", &[]));
    assert_eq!((r.status, r.body.as_str()), (200, "a=b%20c"));
    s.stop().unwrap();
    let bare = EdgeServer::bind(plain_config()).unwrap().spawn().unwrap();
    assert_eq!(once(&bare, get("/anything", &[])).status, 404);
    bare.stop().unwrap();
}

#[test]
fn host_must_match_exactly() {
    let s = start(plain_config());
    let with = |host: &str| format!("GET /edge/v1/health HTTP/1.1\r\nHost: {host}\r\n\r\n");
    for ok in [HOST, "EDGE.example.COM", "edge.example.com:8443"] {
        assert_eq!(once(&s, with(ok)).status, 200, "{ok}");
    }
    for bad in [
        "evil.example",
        "edge.example.com.evil.example",
        "evil.edge.example.com",
        "edge.example.com.",
        "edge.example.com:x",
        "127.0.0.1",
        "localhost:80",
    ] {
        let r = once(&s, with(bad));
        assert_eq!(r.status, 421, "{bad}");
        assert_eq!(r.body, r#"{"ok":false,"error":"host_mismatch"}"#);
    }
    // No Host at all is a syntax error (RFC 9112 section 3.2), not a mismatch.
    assert_eq!(once(&s, "GET /edge/v1/health HTTP/1.1\r\n\r\n").status, 400);
    s.stop().unwrap();
}

#[test]
fn oversize_head_and_body_are_refused() {
    let mut cfg = plain_config();
    cfg.max_request_line = 1024;
    cfg.max_head = 4096;
    let s = start(cfg);
    let big = "a".repeat(5000);
    assert_eq!(
        once(&s, get("/edge/v1/health", &[("X-Big", &big)])).status,
        431
    );
    let many: Vec<(String, String)> = (0..70).map(|i| (format!("X-{i}"), "v".into())).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    assert_eq!(once(&s, get("/edge/v1/health", &many)).status, 431);
    assert_eq!(
        once(&s, get(&format!("/{}", "a".repeat(1100)), &[])).status,
        414
    );
    // The default body cap is 64 KiB: exactly at the cap passes, one byte more is 413.
    let at_cap = vec![b'x'; 64 * 1024];
    let r = once(&s, request("POST", "/echo", &[], &at_cap));
    assert_eq!((r.status, r.body.as_str()), (200, r#"{"len":65536}"#));
    let mut c = Client::connect(s.local_addr());
    c.send(request("POST", "/echo", &[], b""));
    assert_eq!(c.reply().unwrap().body, r#"{"len":0}"#);
    let mut c = Client::connect(s.local_addr());
    c.send("POST /echo HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: 65537\r\n\r\n");
    let r = c.reply().unwrap();
    assert_eq!(r.status, 413);
    assert!(c.closed(), "an unread oversized body ends the connection");
    s.stop().unwrap();
}

#[test]
fn binary_bodies_and_pipelined_binary_bytes_are_not_head_bytes() {
    let s = start(plain_config());
    let body: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
    let mut c = Client::connect(s.local_addr());
    let mut raw = request("POST", "/echo", &[], &body);
    raw.extend(request("POST", "/echo", &[], &body));
    c.send(raw);
    assert_eq!(c.reply().unwrap().body, r#"{"len":3000}"#);
    assert_eq!(c.reply().unwrap().body, r#"{"len":3000}"#);
    s.stop().unwrap();
}

#[test]
fn cors_headers_only_for_the_app_origin() {
    let s = start(plain_config());
    let r = once(&s, get("/edge/v1/health", &[("Origin", APP)]));
    assert_eq!(r.header("access-control-allow-origin"), Some(APP));
    assert_eq!(r.header("vary"), Some("Origin"));
    assert_eq!(r.status, 200);
    for other in ["https://evil.example", "http://app.example.com", "null"] {
        let r = once(&s, get("/edge/v1/health", &[("Origin", other)]));
        assert_eq!(r.status, 200, "served, but unreadable cross-origin");
        assert!(r.cors_headers().is_empty(), "{other}: {:?}", r.headers);
        assert_eq!(r.header("vary"), Some("Origin"));
    }
    s.stop().unwrap();
}

fn preflight(origin: &str, pna: bool) -> Vec<u8> {
    let mut extra = vec![
        ("Origin", origin),
        ("Access-Control-Request-Method", "POST"),
        (
            "Access-Control-Request-Headers",
            "authorization,content-type",
        ),
    ];
    if pna {
        extra.push(("Access-Control-Request-Private-Network", "true"));
    }
    request("OPTIONS", "/edge/v1/health", &extra, b"")
}

#[test]
fn preflight_allowed_origin_gets_cors_and_private_network() {
    let s = start(plain_config());
    let r = once(&s, preflight(APP, true));
    assert_eq!(r.status, 204);
    assert_eq!(r.header("access-control-allow-origin"), Some(APP));
    assert_eq!(
        r.header("access-control-allow-private-network"),
        Some("true")
    );
    assert!(
        r.header("access-control-allow-methods")
            .is_some_and(|m| m.contains("POST"))
    );
    let headers = r
        .header("access-control-allow-headers")
        .unwrap()
        .to_ascii_lowercase();
    assert!(headers.contains("authorization") && headers.contains("content-type"));
    assert!(r.header("access-control-max-age").is_some());
    assert!(r.body.is_empty());
    // PNA is a reply to a request for it, nothing more.
    let r = once(&s, preflight(APP, false));
    assert_eq!(r.status, 204);
    assert!(r.header("access-control-allow-private-network").is_none());
    s.stop().unwrap();
}

#[test]
fn preflight_other_origin_is_403_without_any_cors_header() {
    let s = start(plain_config());
    for other in [
        "https://evil.example",
        "http://app.example.com",
        "https://app.example.com.evil.example",
    ] {
        for pna in [false, true] {
            let r = once(&s, preflight(other, pna));
            assert_eq!(r.status, 403, "{other}");
            assert!(r.cors_headers().is_empty(), "{other}: {:?}", r.headers);
        }
    }
    // A wrong Host is answered 421 before CORS is considered.
    let raw = "OPTIONS /x HTTP/1.1\r\nHost: evil.example\r\nOrigin: https://app.example.com\r\n\
               Access-Control-Request-Method: GET\r\n\r\n";
    let r = once(&s, raw);
    assert_eq!(r.status, 421);
    s.stop().unwrap();
}

#[test]
fn rate_limit_per_ip_answers_429_with_retry_after() {
    let mut cfg = plain_config();
    cfg.ip_limit = RateLimit::new(3, 0.0);
    let s = start(cfg);
    let mut c = Client::connect(s.local_addr());
    for _ in 0..3 {
        c.send(get("/edge/v1/health", &[]));
        assert_eq!(c.reply().unwrap().status, 200);
    }
    c.send(get("/edge/v1/health", &[("Origin", APP)]));
    let r = c.reply().unwrap();
    assert_eq!(r.status, 429);
    assert_eq!(r.header("retry-after"), Some("3600"));
    // The app can read the 429 and its Retry-After.
    assert_eq!(r.header("access-control-allow-origin"), Some(APP));
    assert_eq!(
        r.header("access-control-expose-headers"),
        Some("Retry-After")
    );
    // The limit is per source IP, not per connection.
    assert_eq!(once(&s, get("/edge/v1/health", &[])).status, 429);
    s.stop().unwrap();
}

#[test]
fn rate_limit_per_bearer_token() {
    let mut cfg = plain_config();
    cfg.token_limit = RateLimit::new(2, 0.0);
    let s = start(cfg);
    let with = |t: &str| {
        get(
            "/edge/v1/health",
            &[("Authorization", &format!("Bearer {t}"))],
        )
    };
    assert_eq!(once(&s, with("token-a")).status, 200);
    assert_eq!(once(&s, with("token-a")).status, 200);
    let r = once(&s, with("token-a"));
    assert_eq!((r.status, r.header("retry-after")), (429, Some("3600")));
    // Another token and requests without one are unaffected.
    assert_eq!(once(&s, with("token-b")).status, 200);
    for _ in 0..5 {
        assert_eq!(once(&s, get("/edge/v1/health", &[])).status, 200);
    }
    // The token itself never appears in a response.
    assert!(!once(&s, with("token-a")).body.contains("token-a"));
    s.stop().unwrap();
}

#[test]
fn connection_cap_closes_the_extra_connection() {
    let mut cfg = plain_config();
    cfg.max_connections = 2;
    let events = Events::default();
    let s = EdgeServer::bind(cfg)
        .unwrap()
        .handler(app)
        .observer(events.observer())
        .spawn()
        .unwrap();
    let mut c1 = Client::connect(s.local_addr());
    let mut c2 = Client::connect(s.local_addr());
    for c in [&mut c1, &mut c2] {
        c.send(get("/edge/v1/health", &[]));
        assert_eq!(c.reply().unwrap().status, 200);
    }
    let started = Instant::now();
    let mut c3 = Client::connect(s.local_addr());
    // The server may already have closed: a failed write is as good as a closed read.
    c3.stream.write_all(&get("/edge/v1/health", &[])).ok();
    assert!(
        c3.reply().is_none(),
        "the third connection must not be served"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "closed at once, not by a timeout"
    );
    assert!(
        events
            .all()
            .iter()
            .any(|e| matches!(e, Event::Refused { .. }))
    );
    // A slot frees up when a client leaves.
    drop(c1);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut c = Client::connect(s.local_addr());
        c.send(get("/edge/v1/health", &[]));
        if c.reply().is_some_and(|r| r.status == 200) {
            break;
        }
        assert!(Instant::now() < deadline, "slot was never released");
        std::thread::sleep(Duration::from_millis(20));
    }
    s.stop().unwrap();
}

/// Garbage in, a 4xx/5xx or a closed connection out; the server stays up.
#[test]
fn garbage_never_kills_the_server() {
    let s = start(plain_config());
    let long_method = format!(
        "{} / HTTP/1.1\r\nHost: edge.example.com\r\n\r\n",
        "A".repeat(20_000)
    );
    let binary: Vec<u8> = (0..70_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let table: Vec<(&str, Vec<u8>)> = vec![
        ("empty line", b"\r\n".to_vec()),
        ("blank head", b"\r\n\r\n".to_vec()),
        ("method only", b"GET\r\n\r\n".to_vec()),
        ("lone LF", b"GET / HTTP/1.1\nHost: edge.example.com\n\n".to_vec()),
        ("NUL in target", b"GET /\0 HTTP/1.1\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("NUL in header", b"GET / HTTP/1.1\r\nHost: edge.example.com\r\nX: a\0b\r\n\r\n".to_vec()),
        ("high bytes", b"GET /\xff\xfe HTTP/1.1\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("bad version", b"GET / HTTP/9.9\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("absolute form", b"GET http://edge.example.com/ HTTP/1.1\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("CONNECT", b"CONNECT edge.example.com:443 HTTP/1.1\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("TRACE", b"TRACE / HTTP/1.1\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("two Hosts", b"GET / HTTP/1.1\r\nHost: edge.example.com\r\nHost: edge.example.com\r\n\r\n".to_vec()),
        ("folded header", b"GET / HTTP/1.1\r\nHost: edge.example.com\r\n X: y\r\n\r\n".to_vec()),
        ("negative length", b"POST / HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: -5\r\n\r\n".to_vec()),
        ("huge length", b"POST / HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: 99999999999999999999\r\n\r\n".to_vec()),
        ("chunked", b"POST / HTTP/1.1\r\nHost: edge.example.com\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec()),
        ("smuggling", b"POST / HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()),
        ("bad expect", b"POST / HTTP/1.1\r\nHost: edge.example.com\r\nExpect: magic\r\nContent-Length: 1\r\n\r\n".to_vec()),
        ("short body", b"POST /echo HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: 10\r\n\r\nabc".to_vec()),
        ("cut in the head", b"GET / HTTP/1.1\r\nHost: edge.exa".to_vec()),
        ("TLS hello on plain port", vec![0x16, 0x03, 0x01, 0x00, 0x05, 0x01, 0x00, 0x00, 0x01, 0x00]),
        ("long method", long_method.into_bytes()),
        ("binary noise", binary),
    ];
    for (name, bytes) in &table {
        let mut stream = TcpStream::connect(s.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // The server may close before everything is sent; that is an acceptable answer.
        stream.write_all(bytes).ok();
        stream.shutdown(std::net::Shutdown::Write).ok();
        let mut c = Client::from_stream(stream);
        let out = c.read_to_end();
        let text = String::from_utf8_lossy(&out);
        assert!(
            out.is_empty() || text.starts_with("HTTP/1.1 4") || text.starts_with("HTTP/1.1 5"),
            "{name}: {text}"
        );
        // Still healthy.
        assert_eq!(
            once(&s, get("/edge/v1/health", &[])).status,
            200,
            "after {name}"
        );
    }
    s.stop().unwrap();
}

#[test]
fn keep_alive_pipelining_and_connection_close() {
    let s = start(plain_config());
    let mut c = Client::connect(s.local_addr());
    // Two requests in one write: both are answered, in order.
    let mut both = get("/edge/v1/health", &[]);
    both.extend(request("POST", "/echo", &[], b"hello"));
    c.send(both);
    assert_eq!(c.reply().unwrap().body, r#"{"ok":true,"site":"site-1"}"#);
    let r = c.reply().unwrap();
    assert_eq!(r.body, r#"{"len":5}"#);
    assert_eq!(r.header("connection"), Some("keep-alive"));
    // `Connection: close` is honoured and announced.
    c.send(get("/edge/v1/health", &[("Connection", "close")]));
    let r = c.reply().unwrap();
    assert_eq!((r.status, r.header("connection")), (200, Some("close")));
    assert!(c.closed());
    // HTTP/1.0 without keep-alive closes too.
    let mut c = Client::connect(s.local_addr());
    c.send("GET /edge/v1/health HTTP/1.0\r\nHost: edge.example.com\r\n\r\n");
    assert_eq!(c.reply().unwrap().status, 200);
    assert!(c.closed());
    s.stop().unwrap();
}

#[test]
fn expect_continue_gets_an_interim_response() {
    let s = start(plain_config());
    let mut c = Client::connect(s.local_addr());
    c.send("POST /echo HTTP/1.1\r\nHost: edge.example.com\r\nExpect: 100-continue\r\nContent-Length: 3\r\n\r\n");
    let r = c.reply().unwrap();
    assert_eq!(r.status, 100);
    c.send("abc");
    assert_eq!(c.reply().unwrap().body, r#"{"len":3}"#);
    s.stop().unwrap();
}

#[test]
fn a_panicking_handler_is_a_500_and_the_server_lives() {
    let events = Events::default();
    let s = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(app)
        .observer(events.observer())
        .spawn()
        .unwrap();
    let mut c = Client::connect(s.local_addr());
    c.send(get("/panic", &[]));
    let r = c.reply().unwrap();
    assert_eq!((r.status, r.header("connection")), (500, Some("close")));
    assert!(
        !r.body.contains("handler bug"),
        "no internals in the answer"
    );
    assert!(
        events
            .all()
            .iter()
            .any(|e| matches!(e, Event::HandlerPanic { .. }))
    );
    assert_eq!(once(&s, get("/edge/v1/health", &[])).status, 200);
    // A handler may not send a 1xx.
    let s2 = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(|_: &dl_edge::Request| Response::json(101, "{}"))
        .spawn()
        .unwrap();
    assert_eq!(once(&s2, get("/x", &[])).status, 500);
    s.stop().unwrap();
    s2.stop().unwrap();
}

#[test]
fn slow_clients_are_timed_out() {
    let mut cfg = plain_config();
    cfg.request_timeout = Duration::from_millis(300);
    let s = start(cfg);
    // Half a head, then silence: 408 and close (RFC 9110 section 15.5.9).
    let mut c = Client::connect(s.local_addr());
    c.send("GET /edge/v1/health HTTP/1.1\r\nHost: edge.");
    assert_eq!(c.reply().unwrap().status, 408);
    assert!(c.closed());
    // Nothing at all: closed without an answer.
    let mut c = Client::connect(s.local_addr());
    assert!(c.reply().is_none());
    // Headers promise a body that never comes.
    let mut c = Client::connect(s.local_addr());
    c.send("POST /echo HTTP/1.1\r\nHost: edge.example.com\r\nContent-Length: 10\r\n\r\nabc");
    assert_eq!(c.reply().unwrap().status, 408);
    s.stop().unwrap();
}

#[test]
fn bind_refuses_non_lan_addresses() {
    let mut cfg = plain_config();
    cfg.bind = "0.0.0.0:0".parse().unwrap();
    assert!(matches!(
        EdgeServer::bind(cfg),
        Err(dl_edge::Error::Config(_))
    ));
    let mut cfg = plain_config();
    cfg.bind = "8.8.8.8:0".parse().unwrap();
    assert!(EdgeServer::bind(cfg).is_err());
    let mut cfg = plain_config();
    cfg.host = "not a host".into();
    assert!(EdgeServer::bind(cfg).is_err());
}

#[test]
fn shutdown_ends_the_accept_loop() {
    let s = start(plain_config());
    let addr = s.local_addr();
    assert_eq!(once(&s, get("/edge/v1/health", &[])).status, 200);
    s.stop().unwrap();
    // Nobody listens any more.
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
}

#[test]
fn per_ip_cap_closes_connections_over_the_limit_from_one_ip() {
    let mut cfg = plain_config();
    cfg.max_connections = 64;
    cfg.max_connections_per_ip = 3;
    let events = Events::default();
    let s = EdgeServer::bind(cfg)
        .unwrap()
        .handler(app)
        .observer(events.observer())
        .spawn()
        .unwrap();
    // Three connections from 127.0.0.1 are served and kept open ...
    let mut held: Vec<Client> = (0..3).map(|_| Client::connect(s.local_addr())).collect();
    for c in &mut held {
        c.send(get("/edge/v1/health", &[]));
        assert_eq!(c.reply().unwrap().status, 200);
    }
    // ... the fourth and fifth are closed unanswered although 64 are allowed in all.
    for _ in 0..2 {
        let mut extra = Client::connect(s.local_addr());
        extra.stream.write_all(&get("/edge/v1/health", &[])).ok();
        assert!(extra.reply().is_none(), "a fourth connection from one IP");
    }
    let refused = events
        .all()
        .iter()
        .filter(|e| matches!(e, Event::Refused { .. }))
        .count();
    assert_eq!(refused, 2);
    // Closing one frees its slot: the next connection is served again.
    drop(held.pop());
    let started = Instant::now();
    loop {
        let mut c = Client::connect(s.local_addr());
        c.stream.write_all(&get("/edge/v1/health", &[])).ok();
        if c.reply().is_some_and(|r| r.status == 200) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the slot was never released"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    s.stop().unwrap();
}

#[test]
fn zero_per_ip_cap_is_refused() {
    let mut cfg = plain_config();
    cfg.max_connections_per_ip = 0;
    assert!(matches!(
        EdgeServer::bind(cfg),
        Err(dl_edge::Error::Config(_))
    ));
}

#[test]
fn handler_cannot_widen_the_cors_policy() {
    let s = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(|_: &dl_edge::Request| {
            Response::json(200, "{}")
                .with_header("Access-Control-Allow-Origin", "*")
                .unwrap()
                .with_header("access-control-allow-credentials", "true")
                .unwrap()
                .with_header("Access-Control-Expose-Headers", "X-Secret")
                .unwrap()
                .with_header("X-Own", "kept")
                .unwrap()
        })
        .spawn()
        .unwrap();
    // The allowed origin gets exactly the policy's headers.
    let r = once(&s, get("/x", &[("Origin", APP)]));
    assert_eq!(r.header("access-control-allow-origin"), Some(APP));
    assert_eq!(
        r.header("access-control-expose-headers"),
        Some("Retry-After")
    );
    assert_eq!(r.header("access-control-allow-credentials"), None);
    assert_eq!(r.header("x-own"), Some("kept"));
    // Any other origin, or none, gets none of the handler's.
    for extra in [vec![("Origin", "https://evil.example")], vec![]] {
        let r = once(&s, get("/x", &extra));
        assert!(r.cors_headers().is_empty(), "{:?}", r.headers);
        assert_eq!(r.header("x-own"), Some("kept"));
    }
    s.stop().unwrap();
}
