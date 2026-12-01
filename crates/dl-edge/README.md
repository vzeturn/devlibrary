# dl-edge

The LAN edge server core for the DevLibrary agent (ADR 0011 D1, slice 12b of RT-1318): a small
HTTP/1.1 server with a WebSocket upgrade, on blocking `std` sockets and `dl-tls` server mode.
Zero third-party dependencies; it reuses `dl-http` (headers, methods, status codes), `dl-ws`
(RFC 6455 handshake and framing), `dl-hash`, `dl-time`, and `dl-ed25519` with `dl-encoding`
for offline tokens.

This crate is the **server core** plus offline token verification (slice 15,
[`OfflineTokenAuth`]). It is not wired into the agent service, it has no read/write API
(16-17), no push (18) and no DNS or ACME (13-14). The agent supplies a [`Handler`] and an
[`Authenticator`] (for example [`OfflineTokenAuth`]).

## What it enforces

| Rule | Behaviour |
|------|-----------|
| Bind | An explicit LAN address (loopback, RFC 1918, link-local, IPv6 unique-local). A wildcard or public address is refused unless `allow_any_interface` is set. Plain TCP (no TLS) is for tests and binds loopback only. |
| Connections | One thread per connection, at most `max_connections` (default 64) and `max_connections_per_ip` (default 8) at once, checked at accept; the next one is closed at once. The TLS handshake as a whole must finish within `request_timeout`. Per-request timeout, idle keep-alive timeout, write timeout, at most 1000 requests per connection. |
| Parser | HTTP/1.1 and 1.0, keep-alive, pipelining. Request line at most 8 KiB (414), head at most 16 KiB (431), at most 64 header fields (431), body at most 64 KiB (413). Obsolete line folding, lone CR/LF, control and non-ASCII bytes, duplicate `Host` or `Content-Length`, `Transfer-Encoding` (501, or 400 together with `Content-Length`), absolute-form targets, `TRACE` and unknown methods are refused. Malformed input never panics. |
| Host | Only `Host` equal to `EdgeConfig::host` (case-insensitive, optional port) is served, else 421. With TLS, an SNI that differs from the host is also 421 (a missing SNI is accepted). |
| CORS | Only `EdgeConfig::app_origin`. A preflight from it gets `Access-Control-Allow-Origin`, methods, headers and, when the browser asked for it, `Access-Control-Allow-Private-Network: true`. A preflight from any other origin gets 403 and no CORS header. Other origins' plain requests are served without CORS headers. |
| Rate limit | Token bucket per source IP and per bearer token (SHA-256 of the token), 429 with `Retry-After`. Both tables are bounded. |
| WebSocket | `GET /edge/v1/ws`: Origin check, `Authenticator` (default: deny, 401), RFC 6455 handshake, then the stream goes to your `WsHandler` as a `dl_ws::WebSocket<EdgeStream>`. |
| Responses | Always `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`; the server owns `Content-Length`, `Connection` and `Date`. |
| No admin | The only built-in routes are `GET /edge/v1/health` (`{"ok":true,"site":"<site>"}`, no tenant data) and the WebSocket route. |

## Example

Plain TCP on loopback, as the tests use it; with TLS you build the config with
`EdgeConfig::new(..., dl_tls::ServerConfig)` instead.

```rust
use std::io::{Read, Write};
use std::net::TcpStream;
use dl_edge::{EdgeConfig, EdgeServer, Request, Response};

let config = EdgeConfig::plain_for_tests(
    "127.0.0.1:0".parse()?,         // port 0: the OS picks one
    "s1.lan.example.com",           // the only Host answered
    "site-1",
    "https://app.example.com",      // the only CORS origin
);
let server = EdgeServer::bind(config)?
    .handler(|req: &Request| match req.path.as_str() {
        "/hello" => Response::text(200, "hello"),
        _ => Response::json(404, r#"{"ok":false}"#),
    })
    .spawn()?;

let mut c = TcpStream::connect(server.local_addr())?;
c.write_all(b"GET /edge/v1/health HTTP/1.1\r\nHost: s1.lan.example.com\r\nConnection: close\r\n\r\n")?;
let mut reply = String::new();
c.read_to_string(&mut reply)?;
assert!(reply.starts_with("HTTP/1.1 200 OK"));
assert!(reply.ends_with(r#"{"ok":true,"site":"site-1"}"#));

server.stop()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

### WebSocket sessions and authentication

```rust,no_run
use dl_edge::{Denial, EdgeConfig, EdgeServer, EdgeStream, Principal, Request};
use dl_ws::{Message, WebSocket};

fn authenticate(req: &Request) -> Result<Principal, Denial> {
    // Slice 15 verifies a signed session token here. Browsers cannot set headers on a
    // WebSocket, so the token usually arrives in the query string.
    match req.query.as_deref() {
        Some("token=letmein") => Ok(Principal::new("device-7")),
        _ => Err(Denial::Unauthorized),
    }
}

fn session(who: Principal, mut ws: WebSocket<EdgeStream>) {
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                if ws.send_text(&format!("{}: {t}", who.subject)).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            // The read timeout is `ws_read_timeout`: nothing arrived, send pings or queued
            // messages here.
            Err(e) if e.is_timeout() => {}
            Err(_) => return,
        }
    }
}

# fn demo(config: EdgeConfig) -> Result<(), dl_edge::Error> {
EdgeServer::bind(config)?
    .authenticator(authenticate)
    .ws_handler(session)
    .run()
# }
```

## Offline tokens (slice 15)

When the WAN is down the edge cannot ask the cloud who a caller is, so LAN clients carry a
short-lived token the hub minted while it was reachable, and the edge verifies it with
nothing but the site's **public** keys. The edge never holds a key that can mint.

```text
dle1.<kid>.<base64url claims>.<base64url Ed25519 signature over "dle1.<kid>.<claims>">
```

The claims are a fixed binary layout (issued at, expires at, tenant, site, subject, up to 32
scopes; documented in `src/token/mod.rs` and pinned by a golden token). [`OfflineTokenAuth`]
accepts a token when, in this order:

| Check | Refusal ([`TokenError::code`]) | HTTP |
|-------|-------------------------------|------|
| present (`Authorization: Bearer`, or `access_token` in the query of a WebSocket upgrade only; both at once is refused) | `missing`, `malformed` | 401 |
| at most 4 KiB, four parts, canonical unpadded base64url, 64-byte signature | `malformed` | 401 |
| prefix `dle1` | `unsupported_version` | 401 |
| key id in the [`SiteKeys`] (one key, or two during a rotation) | `unknown_key` | 401 |
| Ed25519 signature (RFC 8032, checked before the claims are decoded) | `bad_signature` | 401 |
| claims decode exactly (no trailing bytes, `[A-Za-z0-9._:@/-]` text, expiry after issue) | `malformed` | 401 |
| tenant and site equal this edge's | `wrong_tenant`, `wrong_site` | 401 |
| issued at <= now + skew, now < expires at + skew (skew default 60 s) | `not_yet_valid`, `expired` | 401 |
| expires at - issued at <= max lifetime (default 12 h) | `lifetime_too_long` | 401 |
| the required scope, when one is set | `missing_scope` | 403 |

A valid token becomes a [`Principal`] with `subject`, `tenant`, `site`, `scopes` and
`expires_at`. Refusal codes never contain any part of the token.

```rust
use dl_edge::token::SigningKey;
use dl_edge::{OfflineTokenAuth, SiteKeys, TokenClaims, TokenError, mint};

// Hub side: the seed is a secret of the hub; only the public key goes to the edge.
let hub_key = SigningKey::from_seed(&[42u8; 32]);
let claims = TokenClaims::new("tenant-a", "site-1", "waiter-3", 1_800_000_000, 1_800_003_600)
    .scope("edge.connect")
    .scope("role:waiter");
let token = mint(&hub_key, "2026a", &claims)?;

// Edge side: verify offline. A second key can be added with `.with(kid, key)` to rotate.
let keys = SiteKeys::new("2026a", hub_key.verifying_key())?;
let auth = OfflineTokenAuth::new("tenant-a", "site-1", keys)?.require_scope("edge.connect");
assert_eq!(auth.verify_at(&token, 1_800_000_100)?.subject, "waiter-3");
assert_eq!(auth.verify_at(&token, 1_800_009_999), Err(TokenError::Expired));
// Plug it in: `EdgeServer::bind(config)?.authenticator(auth)`; a handler can call
// `auth.check(&request)` for plain requests and log `TokenError::code()` on refusal.
# Ok::<(), TokenError>(())
```

`EdgeServer::observer` takes a callback for `Event`s (refused connections, failed handshakes,
rejected requests, handler panics, I/O errors); events never contain tokens or bodies.

## Tests

`cargo test -p dl-edge` runs unit tests (parser table and a deterministic random-input run,
token bucket with synthetic clocks, Host/CORS rules) and loopback integration tests:

- `tests/http.rs`: health, Host, 431/414/413, CORS and Private Network Access, rate limits,
  connection cap, garbage inputs, keep-alive, pipelining, timeouts, handler panic.
- `tests/ws.rs`: the RFC 6455 section 1.3 accept key, the section 5.7 frames, auth outcomes.
- `tests/token.rs`: minted tokens open or are refused a WebSocket on a running server (query
  and bearer, rotation key, every 401 and the 403), and a handler authenticating plain requests.
- `src/token/tests.rs`: every refusal path, the documented byte layout, a golden token (its
  signature also produced and verified by `openssl pkeyutl`), and a mutation run.
- `tests/tls.rs`: dl-tls client against the edge (SNI and Host), plus `curl` and
  `openssl s_client` as independent peers when installed (skipped with a note otherwise;
  skipped entirely where dl-tls has no server backend, i.e. macOS).

The test certificates are the test-only ones in `crates/dl-tls/testdata`.

## Limits

- Request bodies are `Content-Length` only; chunked request bodies are answered 501.
- No HTTP/2, no compression, no range requests, no subprotocol or extension negotiation on
  WebSocket (no `permessage-deflate`).
- The TLS handshake itself has per-read timeouts but no overall deadline (dl-tls `accept` is
  blocking); the connection cap bounds what a slow client can hold.
- Shutdown stops accepting and lets open connections end at their next request boundary or
  timeout; it does not wait for them.
- Not for the browser target: it needs sockets, threads and a clock, so on
  `wasm32-unknown-unknown` the crate builds but is empty.
- macOS has no dl-tls server backend yet, so only the plain test mode runs there.
- Offline tokens cannot be revoked before they expire (no revocation list, no `jti`): keep
  lifetimes short and rotate the site key to cut every token of a key off. A token sent in
  the query string is not counted by the per-token rate limit (only `Authorization` is), and
  one Ed25519 verification costs about 0.2 ms (release build), bounded by the per-IP limit.
