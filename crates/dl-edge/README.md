# dl-edge

The LAN edge server core for the DevLibrary agent (ADR 0011 D1, slice 12b of RT-1318): a small
HTTP/1.1 server with a WebSocket upgrade, on blocking `std` sockets and `dl-tls` server mode.
Zero third-party dependencies; it reuses `dl-http` (headers, methods, status codes), `dl-ws`
(RFC 6455 handshake and framing), `dl-hash` and `dl-time`.

This crate is the **server core only**. It is not wired into the agent service, it does not
verify tokens (slice 15), it has no read/write API (16-17), no push (18) and no DNS or ACME
(13-14). The agent supplies a [`Handler`] and, later, an [`Authenticator`].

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

`EdgeServer::observer` takes a callback for `Event`s (refused connections, failed handshakes,
rejected requests, handler panics, I/O errors); events never contain tokens or bodies.

## Tests

`cargo test -p dl-edge` runs unit tests (parser table and a deterministic random-input run,
token bucket with synthetic clocks, Host/CORS rules) and loopback integration tests:

- `tests/http.rs`: health, Host, 431/414/413, CORS and Private Network Access, rate limits,
  connection cap, garbage inputs, keep-alive, pipelining, timeouts, handler panic.
- `tests/ws.rs`: the RFC 6455 section 1.3 accept key, the section 5.7 frames, auth outcomes.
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
