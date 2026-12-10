//! Offline edge tokens end to end: minted tokens open (or are refused) a WebSocket on a real
//! `EdgeServer`, and a handler authenticates plain requests with the same verifier. The
//! system clock is used throughout, as on a site with the WAN down.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::*;
use dl_edge::token::SigningKey;
use dl_edge::{
    EdgeServer, EdgeStream, OfflineTokenAuth, Principal, Request, Response, RunningServer,
    SiteKeys, TokenClaims, TokenError, mint,
};
use dl_ws::{Config, Message, Role, WebSocket};

const TENANT: &str = "tenant-a";
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn current() -> SigningKey {
    SigningKey::from_seed(&[11; 32])
}

fn next() -> SigningKey {
    SigningKey::from_seed(&[12; 32])
}

fn auth() -> OfflineTokenAuth {
    let keys = SiteKeys::new("2026a", current().verifying_key())
        .unwrap()
        .with("2026b", next().verifying_key())
        .unwrap();
    OfflineTokenAuth::new(TENANT, SITE, keys)
        .unwrap()
        .require_scope("edge.connect")
}

fn claims(subject: &str) -> TokenClaims {
    TokenClaims::new(TENANT, SITE, subject, now() - 5, now() + 300)
        .scope("edge.connect")
        .scope("role:waiter")
}

fn token(c: &TokenClaims) -> String {
    mint(&current(), "2026a", c).unwrap()
}

/// `whoami` answers `subject|tenant|scopes`.
fn session(p: Principal, mut ws: WebSocket<EdgeStream>) {
    while let Ok(m) = ws.read() {
        match m {
            Message::Text(t) if t == "whoami" => {
                let who = format!(
                    "{}|{}|{}",
                    p.subject,
                    p.tenant.as_deref().unwrap_or("-"),
                    p.scopes.join(",")
                );
                if ws.send_text(&who).is_err() {
                    return;
                }
            }
            Message::Close(_) => return,
            _ => {}
        }
    }
}

fn server() -> RunningServer {
    let http = auth();
    EdgeServer::bind(plain_config())
        .unwrap()
        .handler(move |req: &Request| match http.check(req) {
            Ok(p) => Response::text(200, p.subject),
            Err(TokenError::MissingScope) => Response::text(403, "forbidden"),
            Err(e) => Response::text(401, e.code()),
        })
        .authenticator(auth())
        .ws_handler(session)
        .spawn()
        .unwrap()
}

fn upgrade(target: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let mut headers = vec![
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Key", KEY),
        ("Sec-WebSocket-Version", "13"),
        ("Origin", APP),
    ];
    headers.extend_from_slice(extra);
    get(target, &headers)
}

#[test]
fn a_query_token_opens_a_session_as_its_subject() {
    let s = server();
    let mut c = Client::connect(s.local_addr());
    let t = token(&claims("waiter-3"));
    c.send(upgrade(&format!("/edge/v1/ws?access_token={t}"), &[]));
    assert_eq!(c.reply().unwrap().status, 101);
    let mut ws = WebSocket::from_raw(c.stream, Role::Client, Config::default());
    ws.send_text("whoami").unwrap();
    assert_eq!(
        ws.read().unwrap(),
        Message::Text("waiter-3|tenant-a|edge.connect,role:waiter".into())
    );
    s.stop().unwrap();
}

#[test]
fn a_bearer_header_and_the_rotation_key_also_open_a_session() {
    let s = server();
    let t = mint(&next(), "2026b", &claims("device-9")).unwrap();
    let auth_header = format!("Bearer {t}");
    let r = once(
        &s,
        upgrade("/edge/v1/ws", &[("Authorization", &auth_header)]),
    );
    assert_eq!(r.status, 101);
    s.stop().unwrap();
}

#[test]
fn refused_tokens_get_401_and_a_missing_scope_403() {
    let s = server();
    let stale = TokenClaims::new(TENANT, SITE, "u", now() - 900, now() - 300).scope("edge.connect");
    let other_site =
        TokenClaims::new(TENANT, "site-2", "u", now(), now() + 60).scope("edge.connect");
    let other_tenant =
        TokenClaims::new("tenant-b", SITE, "u", now(), now() + 60).scope("edge.connect");
    let future =
        TokenClaims::new(TENANT, SITE, "u", now() + 600, now() + 900).scope("edge.connect");
    let no_scope = TokenClaims::new(TENANT, SITE, "u", now(), now() + 60).scope("role:waiter");
    let good = token(&claims("u"));
    let cases = [
        (String::new(), 401),
        (token(&stale), 401),
        (token(&other_site), 401),
        (token(&other_tenant), 401),
        (token(&future), 401),
        (mint(&current(), "2025z", &claims("u")).unwrap(), 401),
        (
            mint(&SigningKey::from_seed(&[99; 32]), "2026a", &claims("u")).unwrap(),
            401,
        ),
        (good.replacen("dle1", "dle2", 1), 401),
        ("not-a-token".into(), 401),
        (token(&no_scope), 403),
        (good, 101),
    ];
    for (t, status) in &cases {
        let r = once(&s, upgrade(&format!("/edge/v1/ws?access_token={t}"), &[]));
        assert_eq!(r.status, *status, "{t:?}");
    }
    s.stop().unwrap();
}

#[test]
fn a_handler_verifies_plain_requests_with_the_same_tokens() {
    let s = server();
    let t = token(&claims("waiter-3"));
    let bearer = format!("Bearer {t}");
    let r = once(&s, get("/orders", &[("Authorization", &bearer)]));
    assert_eq!((r.status, r.body.as_str()), (200, "waiter-3"));
    // Outside a WebSocket upgrade the query string is never a credential.
    let r = once(&s, get(&format!("/orders?access_token={t}"), &[]));
    assert_eq!(r.status, 401);
    assert!(r.body.contains("missing"), "{}", r.body);
    let r = once(
        &s,
        get("/orders", &[("Authorization", "Bearer dle1.x.y.z")]),
    );
    assert_eq!(r.status, 401);
    s.stop().unwrap();
}
