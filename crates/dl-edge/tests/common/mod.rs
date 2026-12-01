//! Helpers shared by the integration tests: server start-up and a raw HTTP/1.1 client.
//!
//! The client writes bytes and parses responses by hand on purpose, so the tests check the
//! wire format against the RFCs and not against the code under test.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dl_edge::{EdgeConfig, EdgeServer, Event, Request, Response, RunningServer};

pub const HOST: &str = "edge.example.com";
pub const APP: &str = "https://app.example.com";
pub const SITE: &str = "site-1";

/// Plain-TCP loopback configuration with limits loose enough not to interfere.
pub fn plain_config() -> EdgeConfig {
    let mut cfg = EdgeConfig::plain_for_tests("127.0.0.1:0".parse().unwrap(), HOST, SITE, APP);
    cfg.ip_limit = dl_edge::RateLimit::new(10_000, 10_000.0);
    cfg.token_limit = dl_edge::RateLimit::new(10_000, 10_000.0);
    cfg.max_connections_per_ip = 1000; // every test client is 127.0.0.1
    cfg.request_timeout = Duration::from_secs(5);
    cfg.idle_timeout = Duration::from_secs(5);
    cfg
}

/// `/echo` reports the body length, `/panic` panics, everything else is 404.
pub fn app(req: &Request) -> Response {
    match req.path.as_str() {
        "/echo" => Response::json(200, format!("{{\"len\":{}}}", req.body.len())),
        "/query" => Response::text(200, req.query.clone().unwrap_or_default()),
        "/panic" => panic!("handler bug (expected by the test)"),
        _ => Response::json(404, r#"{"ok":false,"error":"app_404"}"#),
    }
}

pub fn start(cfg: EdgeConfig) -> RunningServer {
    EdgeServer::bind(cfg).unwrap().handler(app).spawn().unwrap()
}

/// Records every event the server reports.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Vec<Event>>>);

impl Events {
    pub fn observer(&self) -> impl Fn(&Event) + Send + Sync + 'static {
        let log = Arc::clone(&self.0);
        move |e| log.lock().unwrap().push(e.clone())
    }

    pub fn all(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

/// One parsed response.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Names of the `Access-Control-*` headers present.
    pub fn cors_headers(&self) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(n, _)| n.to_ascii_lowercase().starts_with("access-control"))
            .map(|(n, _)| n.clone())
            .collect()
    }
}

/// A TCP connection with a read buffer, so keep-alive and pipelining can be tested.
pub struct Client {
    pub stream: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    pub fn connect(addr: std::net::SocketAddr) -> Client {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Client {
            stream,
            buf: Vec::new(),
        }
    }

    pub fn from_stream(stream: TcpStream) -> Client {
        Client {
            stream,
            buf: Vec::new(),
        }
    }

    pub fn send(&mut self, raw: impl AsRef<[u8]>) {
        self.stream.write_all(raw.as_ref()).unwrap();
    }

    /// Reads one response. `None` when the server closed before sending anything.
    /// `head_only` is for answers to `HEAD`, whose `Content-Length` has no body behind it.
    pub fn reply_for(&mut self, head_only: bool) -> Option<Reply> {
        let end = loop {
            if let Some(p) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p;
            }
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) if self.buf.is_empty() => return None,
                Ok(0) | Err(_) => panic!(
                    "truncated response: {:?}",
                    String::from_utf8_lossy(&self.buf)
                ),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8(self.buf[..end].to_vec()).unwrap();
        self.buf.drain(..end + 4);
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap();
        let mut parts = status_line.splitn(3, ' ');
        assert_eq!(parts.next(), Some("HTTP/1.1"), "{status_line}");
        let status: u16 = parts.next().unwrap().parse().unwrap();
        let headers: Vec<(String, String)> = lines
            .map(|l| {
                let (n, v) = l.split_once(':').unwrap();
                (n.to_owned(), v.trim().to_owned())
            })
            .collect();
        let len = headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
            .map(|(_, v)| v.parse::<usize>().unwrap());
        let mut body = Vec::new();
        if !head_only && status != 204 && status != 101 && status != 100 {
            let len = len.expect("response without Content-Length");
            while self.buf.len() < len {
                let mut chunk = [0u8; 4096];
                let n = self.stream.read(&mut chunk).unwrap();
                assert!(n > 0, "truncated body");
                self.buf.extend_from_slice(&chunk[..n]);
            }
            body = self.buf.drain(..len).collect();
        }
        Some(Reply {
            status,
            headers,
            body: String::from_utf8(body).unwrap(),
        })
    }

    pub fn reply(&mut self) -> Option<Reply> {
        self.reply_for(false)
    }

    /// Whether the server has closed the connection (reads end of stream or a reset).
    pub fn closed(&mut self) -> bool {
        let mut b = [0u8; 1];
        matches!(self.stream.read(&mut b), Ok(0) | Err(_)) && self.buf.is_empty()
    }

    /// Exactly `n` more bytes (those already buffered first).
    pub fn read_bytes(&mut self, n: usize) -> Vec<u8> {
        while self.buf.len() < n {
            let mut chunk = [0u8; 4096];
            let got = self.stream.read(&mut chunk).unwrap();
            assert!(
                got > 0,
                "connection closed after {} of {n} bytes",
                self.buf.len()
            );
            self.buf.extend_from_slice(&chunk[..got]);
        }
        self.buf.drain(..n).collect()
    }

    pub fn shutdown_write(&self) {
        self.stream.shutdown(Shutdown::Write).ok();
    }

    /// Everything the server still sends until it closes.
    pub fn read_to_end(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.buf);
        self.stream.read_to_end(&mut out).ok();
        out
    }
}

/// A request with `Host: HOST` plus `extra` header lines.
pub fn request(method: &str, target: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut s = format!("{method} {target} HTTP/1.1\r\nHost: {HOST}\r\n");
    for (n, v) in extra {
        s.push_str(&format!("{n}: {v}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        s.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    s.push_str("\r\n");
    let mut raw = s.into_bytes();
    raw.extend_from_slice(body);
    raw
}

pub fn get(target: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    request("GET", target, extra, b"")
}

/// One request on a fresh connection.
pub fn once(server: &RunningServer, raw: impl AsRef<[u8]>) -> Reply {
    let mut c = Client::connect(server.local_addr());
    c.send(raw);
    c.reply().expect("a response")
}
