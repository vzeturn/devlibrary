//! WebSocket upgrade on `/edge/v1/ws`. The handshake values are the worked example of
//! RFC 6455 section 1.3 and the frames those of section 5.7, not output of this code.

mod common;

use common::*;
use dl_edge::{Denial, EdgeServer, EdgeStream, Principal, Request, RunningServer};
use dl_ws::{CloseFrame, Config, Message, Role, WebSocket};

/// RFC 6455 section 1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
/// RFC 6455 section 5.7: a single-frame masked text message "Hello" (mask 37 fa 21 3d) ...
const MASKED_HELLO: [u8; 11] = [
    0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
];
/// ... and a single-frame unmasked text message "Hello".
const UNMASKED_HELLO: [u8; 7] = [0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f];

fn authenticate(req: &Request) -> Result<Principal, Denial> {
    match req.query.as_deref() {
        Some("token=good") => Ok(Principal::new("user-1")),
        Some("token=readonly") => Err(Denial::Forbidden),
        _ => Err(Denial::Unauthorized),
    }
}

/// Echoes text; `whoami` answers with the authenticated subject.
fn session(principal: Principal, mut ws: WebSocket<EdgeStream>) {
    loop {
        match ws.read() {
            Ok(Message::Text(t)) if t == "whoami" => {
                if ws.send_text(&principal.subject).is_err() {
                    return;
                }
            }
            Ok(Message::Text(t)) => {
                if ws.send_text(&t).is_err() {
                    return;
                }
            }
            Ok(Message::Binary(b)) => {
                if ws.send_binary(&b).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

fn server() -> RunningServer {
    EdgeServer::bind(plain_config())
        .unwrap()
        .handler(app)
        .authenticator(authenticate)
        .ws_handler(session)
        .spawn()
        .unwrap()
}

fn upgrade_request(target: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let mut headers = vec![
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Key", KEY),
        ("Sec-WebSocket-Version", "13"),
    ];
    headers.extend_from_slice(extra);
    get(target, &headers)
}

#[test]
fn handshake_uses_the_rfc_6455_accept_value() {
    let s = server();
    let r = once(&s, upgrade_request("/edge/v1/ws?token=good", &[]));
    assert_eq!(r.status, 101);
    assert_eq!(r.header("sec-websocket-accept"), Some(ACCEPT));
    assert_eq!(r.header("upgrade"), Some("websocket"));
    assert_eq!(r.header("connection"), Some("Upgrade"));
    assert!(
        r.header("sec-websocket-extensions").is_none(),
        "no extension is negotiated"
    );
    s.stop().unwrap();
}

#[test]
fn rfc_6455_example_frames_round_trip() {
    let s = server();
    let mut c = Client::connect(s.local_addr());
    // The masked frame rides in the same TCP segment as the upgrade request: the bytes read
    // past the request must reach the session.
    let mut raw = upgrade_request("/edge/v1/ws?token=good", &[]);
    raw.extend_from_slice(&MASKED_HELLO);
    c.send(raw);
    assert_eq!(c.reply().unwrap().status, 101);
    assert_eq!(c.read_bytes(7), UNMASKED_HELLO);
    s.stop().unwrap();
}

#[test]
fn session_runs_with_the_authenticated_principal() {
    let s = server();
    let mut c = Client::connect(s.local_addr());
    c.send(upgrade_request(
        "/edge/v1/ws?token=good",
        &[("Origin", APP)],
    ));
    assert_eq!(c.reply().unwrap().status, 101);
    let mut ws = WebSocket::from_raw(c.stream, Role::Client, Config::default());
    ws.send_text("whoami").unwrap();
    assert_eq!(ws.read().unwrap(), Message::Text("user-1".into()));
    ws.send_binary(&[1, 2, 3]).unwrap();
    assert_eq!(ws.read().unwrap(), Message::Binary(vec![1, 2, 3]));
    ws.ping(b"p").unwrap();
    assert_eq!(ws.read().unwrap(), Message::Pong(b"p".to_vec()));
    ws.close(Some(CloseFrame::normal())).unwrap();
    s.stop().unwrap();
}

#[test]
fn default_authenticator_denies() {
    let s = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(app)
        .ws_handler(session)
        .spawn()
        .unwrap();
    let r = once(&s, upgrade_request("/edge/v1/ws?token=good", &[]));
    assert_eq!(r.status, 401);
    assert_eq!(r.header("www-authenticate"), Some("Bearer"));
    s.stop().unwrap();
}

#[test]
fn authentication_outcomes() {
    let s = server();
    assert_eq!(once(&s, upgrade_request("/edge/v1/ws", &[])).status, 401);
    assert_eq!(
        once(&s, upgrade_request("/edge/v1/ws?token=bad", &[])).status,
        401
    );
    assert_eq!(
        once(&s, upgrade_request("/edge/v1/ws?token=readonly", &[])).status,
        403
    );
    s.stop().unwrap();
}

#[test]
fn origin_is_checked_on_upgrade() {
    let s = server();
    for bad in ["https://evil.example", "null", "http://app.example.com"] {
        let r = once(
            &s,
            upgrade_request("/edge/v1/ws?token=good", &[("Origin", bad)]),
        );
        assert_eq!(r.status, 403, "{bad}");
        assert!(r.header("sec-websocket-accept").is_none());
    }
    assert_eq!(
        once(
            &s,
            upgrade_request("/edge/v1/ws?token=good", &[("Origin", APP)])
        )
        .status,
        101
    );
    s.stop().unwrap();
}

#[test]
fn malformed_handshakes_are_refused() {
    let s = server();
    let t = "/edge/v1/ws?token=good";
    // No key, wrong version, short key, no Upgrade token, a body, a wrong method.
    let no_key = get(
        t,
        &[
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Version", "13"),
        ],
    );
    assert_eq!(once(&s, no_key).status, 400);
    let v8 = get(
        t,
        &[
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Key", KEY),
            ("Sec-WebSocket-Version", "8"),
        ],
    );
    assert_eq!(once(&s, v8).status, 400);
    let short = get(
        t,
        &[
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Key", "c2hvcnQ="),
            ("Sec-WebSocket-Version", "13"),
        ],
    );
    assert_eq!(once(&s, short).status, 400);
    assert_eq!(once(&s, get(t, &[])).status, 400);
    let with_body = request(
        "GET",
        t,
        &[
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Key", KEY),
            ("Sec-WebSocket-Version", "13"),
            ("Content-Length", "2"),
        ],
        b"",
    );
    // (Content-Length is announced but no body follows: refused before waiting for it.)
    assert_eq!(once(&s, with_body).status, 400);
    assert_eq!(once(&s, request("POST", t, &[], b"{}")).status, 405);
    s.stop().unwrap();
}

#[test]
fn without_a_ws_handler_the_route_is_404() {
    let s = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(app)
        .authenticator(authenticate)
        .spawn()
        .unwrap();
    assert_eq!(
        once(&s, upgrade_request("/edge/v1/ws?token=good", &[])).status,
        404
    );
    s.stop().unwrap();
}

#[test]
fn host_check_applies_to_upgrades() {
    let s = server();
    let raw = format!(
        "GET /edge/v1/ws?token=good HTTP/1.1\r\nHost: evil.example\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    assert_eq!(once(&s, raw).status, 421);
    s.stop().unwrap();
}

#[test]
fn http_1_0_upgrade_is_refused() {
    let s = server();
    // RFC 6455 section 4.1: the handshake needs HTTP/1.1 or later.
    let raw = String::from_utf8(upgrade_request("/edge/v1/ws?token=good", &[]))
        .unwrap()
        .replacen("HTTP/1.1", "HTTP/1.0", 1);
    let r = once(&s, raw);
    assert_eq!(r.status, 400);
    assert!(r.body.contains("websocket_needs_http_1_1"), "{}", r.body);
    // The same request over HTTP/1.1 still upgrades.
    assert_eq!(
        once(&s, upgrade_request("/edge/v1/ws?token=good", &[])).status,
        101
    );
    s.stop().unwrap();
}

#[test]
fn a_panicking_authenticator_answers_500_and_the_server_lives() {
    let events = Events::default();
    let s = EdgeServer::bind(plain_config())
        .unwrap()
        .handler(app)
        .authenticator(|_: &Request| -> Result<Principal, Denial> {
            panic!("authenticator bug (expected by the test)")
        })
        .ws_handler(session)
        .observer(events.observer())
        .spawn()
        .unwrap();
    let r = once(&s, upgrade_request("/edge/v1/ws?token=good", &[]));
    assert_eq!(r.status, 500);
    assert!(
        events
            .all()
            .iter()
            .any(|e| matches!(e, dl_edge::Event::HandlerPanic { .. }))
    );
    assert_eq!(once(&s, get("/edge/v1/health", &[])).status, 200);
    s.stop().unwrap();
}
