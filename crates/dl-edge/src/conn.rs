//! One connection: TLS accept, the request loop, routing and the WebSocket upgrade.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dl_hash::{Digest, Sha256};
use dl_http::Method;
use dl_tls::TlsStream;
use dl_ws::{Role, WebSocket};

use crate::config::canonical_ip;
use crate::handler::Principal;
use crate::policy::{self, Origin};
use crate::request::{Head, Limits, bearer, parse_head};
use crate::response::status_code;
use crate::server::Shared;
use crate::{Denial, EdgeStream, Error, Event, Request, Response};

const HEALTH_PATH: &str = "/edge/v1/health";
const WS_PATH: &str = "/edge/v1/ws";

/// How a connection ended its request loop.
enum Done {
    Close,
    /// The 101 was sent; the socket now belongs to the WebSocket handler.
    Upgrade(Principal),
}

/// The result of waiting for a request head.
enum HeadRead {
    Head(Head, usize, Instant),
    /// The peer closed (or stayed silent past the idle timeout) between requests.
    Closed,
    /// The head is unacceptable: answer `status` and close.
    Refused(u16, &'static str),
}

pub(crate) fn serve(shared: &Shared, tcp: TcpStream, peer: SocketAddr) {
    let cfg = &shared.config;
    let setup = tcp
        .set_nodelay(true)
        .and_then(|()| tcp.set_read_timeout(Some(cfg.io_timeout)))
        .and_then(|()| tcp.set_write_timeout(Some(cfg.io_timeout)));
    if let Err(e) = setup {
        report(shared, peer, &e);
        return;
    }
    let mut stream = match &cfg.tls {
        Some(tls) => {
            // The handshake blocks in dl-tls with only per-read timeouts, so a client dripping
            // a byte at a time would hold the connection thread for ever: bound it as a whole.
            // Windows does not wake a blocked read when the deadline shuts the socket down, so
            // no single handshake read may wait longer than the deadline either: the thread
            // (and its connection slot) is free by twice `request_timeout` on every OS.
            let read_limit = cfg.io_timeout.min(cfg.request_timeout);
            if let Err(e) = tcp.set_read_timeout(Some(read_limit)) {
                report(shared, peer, &e);
                return;
            }
            let deadline = match HandshakeDeadline::start(&tcp, cfg.request_timeout) {
                Ok(d) => d,
                Err(e) => {
                    report(shared, peer, &e);
                    return;
                }
            };
            let accepted = TlsStream::accept(tls, tcp);
            drop(deadline);
            match accepted {
                Ok(t) => {
                    if let Err(e) = t.get_ref().set_read_timeout(Some(cfg.io_timeout)) {
                        report(shared, peer, &e);
                        return;
                    }
                    EdgeStream::tls(t, peer)
                }
                Err(e) => {
                    shared.emit(Event::HandshakeFailed {
                        peer,
                        error: e.to_string(),
                    });
                    return;
                }
            }
        }
        None => EdgeStream::plain(tcp, peer),
    };
    match run(shared, &mut stream, peer) {
        Ok(Done::Close) => {}
        Ok(Done::Upgrade(principal)) => {
            let Some(ws) = &shared.ws else { return };
            let socket = WebSocket::from_raw(stream, Role::Server, cfg.ws);
            let ran = panic::catch_unwind(AssertUnwindSafe(|| ws.handle(principal, socket)));
            if ran.is_err() {
                shared.emit(Event::HandlerPanic { peer });
            }
            return; // the handler owned (and has dropped) the stream
        }
        Err(e) => report(shared, peer, &e),
    }
    if let Err(e) = stream.shutdown() {
        report(shared, peer, &e);
    }
}

/// Shuts the socket down when the TLS handshake has not finished within `limit`, which makes
/// the blocked handshake read fail. Dropping it (the handshake ended) cancels the timer.
struct HandshakeDeadline {
    cancel: Option<Sender<()>>,
    timer: Option<JoinHandle<()>>,
}

impl HandshakeDeadline {
    fn start(tcp: &TcpStream, limit: Duration) -> io::Result<HandshakeDeadline> {
        let socket = tcp.try_clone()?;
        let (cancel, cancelled) = mpsc::channel::<()>();
        let timer = thread::Builder::new()
            .name("dl-edge-handshake".to_owned())
            .stack_size(64 * 1024)
            .spawn(move || {
                // Only a real timeout kills the socket; a cancel (or the sender dropping)
                // means the handshake is over.
                if cancelled.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                    socket.shutdown(Shutdown::Both).ok();
                }
            })?;
        Ok(HandshakeDeadline {
            cancel: Some(cancel),
            timer: Some(timer),
        })
    }
}

impl Drop for HandshakeDeadline {
    fn drop(&mut self) {
        drop(self.cancel.take());
        if let Some(timer) = self.timer.take() {
            timer.join().ok();
        }
    }
}

/// Reports an I/O failure unless it is just the peer going away, which is routine.
fn report(shared: &Shared, peer: SocketAddr, e: &io::Error) {
    use io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionReset, NotConnected, UnexpectedEof,
    };
    if !matches!(
        e.kind(),
        BrokenPipe | ConnectionAborted | ConnectionReset | NotConnected | UnexpectedEof
    ) {
        shared.emit(Event::ConnectionError {
            peer,
            error: e.to_string(),
        });
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn run(shared: &Shared, stream: &mut EdgeStream, peer: SocketAddr) -> io::Result<Done> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut served = 0usize;
    loop {
        if shared.stop.load(Ordering::Acquire) {
            return Ok(Done::Close);
        }
        let (head, used, started) = match read_head(shared, stream, &mut buf, served == 0)? {
            HeadRead::Head(head, used, started) => (head, used, started),
            HeadRead::Closed => return Ok(Done::Close),
            HeadRead::Refused(status, reason) => {
                let ctx = Ctx::new(shared, peer, Origin::Absent, false);
                ctx.reject(stream, status, reason, None, false)?;
                return Ok(Done::Close);
            }
        };
        buf.drain(..used);
        served += 1;
        let keep = head.keep_alive && served < shared.config.max_requests_per_connection;
        match handle(shared, stream, &mut buf, head, started, peer, keep)? {
            Step::Continue => {}
            Step::Close => return Ok(Done::Close),
            Step::Upgrade(principal) => return Ok(Done::Upgrade(principal)),
        }
    }
}

fn read_head(
    shared: &Shared,
    stream: &mut EdgeStream,
    buf: &mut Vec<u8>,
    first: bool,
) -> io::Result<HeadRead> {
    let cfg = &shared.config;
    let limits = Limits {
        max_request_line: cfg.max_request_line,
        max_head: cfg.max_head,
        max_headers: cfg.max_headers,
        max_body: cfg.max_body,
    };
    // Pipelined bytes already buffered count as the start of this request.
    let mut started = (!buf.is_empty()).then(Instant::now);
    let mut chunk = [0u8; 4096];
    loop {
        if !buf.is_empty() {
            match parse_head(buf, &limits) {
                Ok(Some((head, used))) => {
                    return Ok(HeadRead::Head(
                        head,
                        used,
                        started.unwrap_or_else(Instant::now),
                    ));
                }
                Ok(None) => {}
                Err(Error::Request { status, reason }) => {
                    return Ok(HeadRead::Refused(status, reason));
                }
                // parse_head only ever refuses with Error::Request.
                Err(_) => return Ok(HeadRead::Refused(400, "bad_request")),
            }
        }
        let wait = match started {
            // Waiting for the first byte: a new connection gets the request timeout (it has
            // just been accepted), a kept-alive one the idle timeout.
            None if first => cfg.request_timeout,
            None => cfg.idle_timeout,
            Some(s) => {
                let left = (s + cfg.request_timeout).saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(HeadRead::Refused(408, "request_timeout"));
                }
                left
            }
        };
        stream.set_read_timeout(Some(wait))?;
        match stream.read(&mut chunk) {
            Ok(0) if buf.is_empty() => return Ok(HeadRead::Closed),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                started.get_or_insert_with(Instant::now);
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if is_timeout(&e) => {
                return Ok(if started.is_none() {
                    HeadRead::Closed
                } else {
                    HeadRead::Refused(408, "request_timeout")
                });
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Reads `len` body bytes (some may already be in `buf`) before `deadline`.
/// `Ok(None)` means the deadline passed.
fn read_body(
    stream: &mut EdgeStream,
    buf: &mut Vec<u8>,
    len: usize,
    deadline: Instant,
) -> io::Result<Option<Vec<u8>>> {
    let from_buf = buf.len().min(len);
    let mut body: Vec<u8> = buf.drain(..from_buf).collect();
    let mut chunk = [0u8; 4096];
    while body.len() < len {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        stream.set_read_timeout(Some(left))?;
        let want = chunk.len().min(len - body.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) if is_timeout(&e) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Some(body))
}

enum Step {
    Continue,
    Close,
    Upgrade(Principal),
}

/// What is needed to answer one request.
struct Ctx<'a> {
    shared: &'a Shared,
    peer: SocketAddr,
    origin: Origin,
    head_only: bool,
}

impl<'a> Ctx<'a> {
    fn new(shared: &'a Shared, peer: SocketAddr, origin: Origin, head_only: bool) -> Ctx<'a> {
        Ctx {
            shared,
            peer,
            origin,
            head_only,
        }
    }

    /// Sends `resp` (the server's own or a handler's) with the CORS headers the request's
    /// origin earns. `Access-Control-*` headers already on it are dropped first: only the
    /// policy sets them.
    fn send(&self, stream: &mut EdgeStream, mut resp: Response, keep: bool) -> io::Result<()> {
        resp.strip_cors();
        self.send_policy(stream, resp, keep)
    }

    /// Sends a response whose CORS headers the policy built itself (the preflight answer).
    fn send_policy(
        &self,
        stream: &mut EdgeStream,
        mut resp: Response,
        keep: bool,
    ) -> io::Result<()> {
        policy::add_vary(&mut resp);
        if self.origin == Origin::Allowed {
            policy::add_cors(&mut resp, &self.shared.config.app_origin);
        }
        stream.write_all(&resp.to_bytes(self.head_only, keep))?;
        stream.flush()
    }

    /// Sends the server's own error answer and reports it.
    fn reject(
        &self,
        stream: &mut EdgeStream,
        status: u16,
        reason: &'static str,
        retry_after: Option<u64>,
        keep: bool,
    ) -> io::Result<()> {
        self.shared.emit(Event::Rejected {
            peer: self.peer,
            status: status_code(status),
            reason,
        });
        let mut resp = Response::error(status, reason);
        if let Some(secs) = retry_after {
            resp.set("Retry-After", &secs.to_string());
        }
        if status == 401 {
            resp.set("WWW-Authenticate", "Bearer");
        }
        self.send(stream, resp, keep)
    }
}

fn split_target(target: &str) -> (&str, Option<&str>) {
    match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    }
}

fn handle(
    shared: &Shared,
    stream: &mut EdgeStream,
    buf: &mut Vec<u8>,
    head: Head,
    started: Instant,
    peer: SocketAddr,
    keep: bool,
) -> io::Result<Step> {
    let cfg = &shared.config;
    let Head {
        method,
        target,
        headers,
        content_length,
        expect_continue,
        minor,
        ..
    } = head;
    let origin_header = headers.get("origin");
    let origin = policy::classify(origin_header, &cfg.app_origin);
    let ctx = Ctx::new(shared, peer, origin, method == Method::Head);
    // An answer before the body is read leaves it on the wire: the connection cannot go on.
    let early_keep = keep && content_length == 0;
    let step = |keep: bool| if keep { Step::Continue } else { Step::Close };

    if let Err(secs) = shared
        .ip_limiter
        .check(&canonical_ip(peer.ip()), Instant::now())
    {
        ctx.reject(stream, 429, "rate_limited", Some(secs), early_keep)?;
        return Ok(step(early_keep));
    }
    if !headers
        .get("host")
        .is_some_and(|h| policy::host_matches(h, &cfg.host))
    {
        ctx.reject(stream, 421, "host_mismatch", None, early_keep)?;
        return Ok(step(early_keep));
    }
    if stream
        .server_name()
        .is_some_and(|sni| !policy::sni_matches(sni, &cfg.host))
    {
        ctx.reject(stream, 421, "sni_mismatch", None, early_keep)?;
        return Ok(step(early_keep));
    }
    if let Some(token) = bearer(&headers) {
        let key = Sha256::digest(token.as_bytes());
        if let Err(secs) = shared.token_limiter.check(&key, Instant::now()) {
            ctx.reject(stream, 429, "rate_limited", Some(secs), early_keep)?;
            return Ok(step(early_keep));
        }
    }
    let (path, query) = split_target(&target);
    let is_preflight = method == Method::Options
        && origin_header.is_some()
        && headers.contains("access-control-request-method");
    if is_preflight {
        let pna = headers.get("access-control-request-private-network") == Some("true");
        let resp = policy::preflight(&ctx.origin, &cfg.app_origin, pna);
        if resp.status.as_u16() >= 400 {
            ctx.shared.emit(Event::Rejected {
                peer,
                status: resp.status,
                reason: "origin_not_allowed",
            });
        }
        ctx.send_policy(stream, resp, early_keep)?;
        return Ok(step(early_keep));
    }

    let mut request = Request {
        method,
        target: target.clone(),
        path: path.to_owned(),
        query: query.map(str::to_owned),
        headers,
        body: Vec::new(),
        peer,
    };
    if request.path == WS_PATH {
        return upgrade(shared, stream, buf, &ctx, &request, content_length, minor);
    }

    if content_length > 0 {
        if expect_continue {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            stream.flush()?;
        }
        let deadline = started + cfg.request_timeout;
        match read_body(stream, buf, content_length, deadline)? {
            Some(body) => request.body = body,
            None => {
                ctx.reject(stream, 408, "request_timeout", None, false)?;
                return Ok(Step::Close);
            }
        }
    }

    let (resp, keep) = if request.path == HEALTH_PATH {
        (health(cfg.site.as_str(), method), keep)
    } else {
        match panic::catch_unwind(AssertUnwindSafe(|| shared.handler.handle(&request))) {
            Ok(r) if r.status.as_u16() >= 200 => (r, keep),
            // A 1xx answer would break the framing: it is a handler bug.
            Ok(_) => (Response::error(500, "internal_error"), false),
            Err(_) => {
                shared.emit(Event::HandlerPanic { peer });
                (Response::error(500, "internal_error"), false)
            }
        }
    };
    ctx.send(stream, resp, keep)?;
    Ok(step(keep))
}

/// The built-in `GET /edge/v1/health`: no tenant data, just that the edge is there.
fn health(site: &str, method: Method) -> Response {
    match method {
        Method::Get | Method::Head => {
            // `site` is validated to [A-Za-z0-9._-]{1,64}: no JSON escaping is needed.
            Response::json(200, format!("{{\"ok\":true,\"site\":\"{site}\"}}"))
        }
        _ => {
            let mut r = Response::error(405, "method_not_allowed");
            r.set("Allow", "GET, HEAD");
            r
        }
    }
}

/// `GET /edge/v1/ws`: origin, auth, RFC 6455 handshake, 101.
fn upgrade(
    shared: &Shared,
    stream: &mut EdgeStream,
    buf: &mut Vec<u8>,
    ctx: &Ctx<'_>,
    request: &Request,
    content_length: usize,
    minor: u8,
) -> io::Result<Step> {
    let cfg = &shared.config;
    let refuse = |stream: &mut EdgeStream, status, reason| -> io::Result<Step> {
        ctx.reject(stream, status, reason, None, false)?;
        Ok(Step::Close)
    };
    if request.method != Method::Get {
        return refuse(stream, 405, "method_not_allowed");
    }
    if shared.ws.is_none() {
        return refuse(stream, 404, "not_found");
    }
    // Browsers do not apply CORS to WebSockets, so the Origin is checked here (RFC 6455
    // section 10.2); a client without an Origin header is not a browser page.
    if ctx.origin == Origin::Denied {
        return refuse(stream, 403, "origin_not_allowed");
    }
    if content_length > 0 {
        return refuse(stream, 400, "upgrade_with_body");
    }
    // RFC 6455 section 4.1: the opening handshake is an HTTP/1.1 (or later) GET.
    if minor == 0 {
        return refuse(stream, 400, "websocket_needs_http_1_1");
    }
    let authenticated = panic::catch_unwind(AssertUnwindSafe(|| shared.auth.authenticate(request)));
    let principal = match authenticated {
        Err(_) => {
            shared.emit(Event::HandlerPanic { peer: ctx.peer });
            return refuse(stream, 500, "internal_error");
        }
        Ok(Ok(p)) => p,
        Ok(Err(Denial::Unauthorized)) => return refuse(stream, 401, "unauthorized"),
        Ok(Err(Denial::Forbidden)) => return refuse(stream, 403, "forbidden"),
    };
    let pairs: Vec<(&str, &str)> = request.headers.iter().collect();
    let accept = match dl_ws::check_request("GET", &pairs) {
        Ok(a) => a,
        Err(_) => return refuse(stream, 400, "bad_websocket_handshake"),
    };
    let reply = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\nCache-Control: no-store\r\n\r\n"
    );
    stream.write_all(reply.as_bytes())?;
    stream.flush()?;
    // Frames the client sent right behind its request belong to the session.
    stream.push_back(std::mem::take(buf));
    stream.set_read_timeout(Some(cfg.ws_read_timeout))?;
    Ok(Step::Upgrade(principal))
}
