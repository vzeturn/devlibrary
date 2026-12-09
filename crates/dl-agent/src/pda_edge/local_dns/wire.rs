//! Just enough DNS (RFC 1035) to ask one server for A records over UDP.
//! The OS resolver is not used: it would hide which server answered.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
const NXDOMAIN: u8 = 3;

/// The A records `server` gives for `name`; empty when it has none.
pub(super) fn query_a(
    server: SocketAddr,
    name: &str,
    timeout: Duration,
    attempts: u32,
) -> Result<Vec<Ipv4Addr>, String> {
    let mut id = [0u8; 2];
    dl_rand::fill(&mut id).map_err(|e| format!("random id: {e}"))?;
    let query = encode(id, name);
    let io = |e: std::io::Error| format!("UDP to {server}: {e}");
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(io)?;
    socket.connect(server).map_err(io)?;
    let mut buf = [0u8; 1500];
    for _ in 0..attempts {
        socket.send(&query).map_err(io)?;
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            socket.set_read_timeout(Some(left)).map_err(io)?;
            match socket.recv(&mut buf) {
                Ok(n) => {
                    let reply = &buf[..n];
                    // Someone else's packet: keep waiting.
                    if reply.get(..2) == Some(&id[..])
                        && reply.get(2).is_some_and(|f| f & 0x80 != 0)
                    {
                        return decode(reply);
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(e) => return Err(io(e)),
            }
        }
    }
    Err("no answer (timed out)".into())
}

fn encode(id: [u8; 2], name: &str) -> Vec<u8> {
    // Recursion desired, one question.
    let mut q = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        // Labels are at most 63 bytes: `Settings` checks the only variable one.
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend(TYPE_A.to_be_bytes());
    q.extend(CLASS_IN.to_be_bytes());
    q
}

pub(super) fn decode(reply: &[u8]) -> Result<Vec<Ipv4Addr>, String> {
    let rcode = reply.get(3).ok_or_else(malformed)? & 0x0F;
    if rcode == NXDOMAIN {
        return Ok(Vec::new());
    }
    if rcode != 0 {
        return Err(format!("server error code {rcode}"));
    }
    answers(reply).ok_or_else(malformed)
}

fn malformed() -> String {
    "malformed DNS answer".into()
}

/// `None` when the packet ends early.
fn answers(reply: &[u8]) -> Option<Vec<Ipv4Addr>> {
    let u16_at = |at: usize| {
        let b = reply.get(at..at + 2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    };
    let mut at = 12;
    for _ in 0..u16_at(4)? {
        at = skip_name(reply, at)? + 4;
    }
    let mut found = Vec::new();
    for _ in 0..u16_at(6)? {
        at = skip_name(reply, at)?;
        let (kind, class) = (u16_at(at)?, u16_at(at + 2)?);
        let len = usize::from(u16_at(at + 8)?);
        let data = reply.get(at + 10..at + 10 + len)?;
        if kind == TYPE_A && class == CLASS_IN {
            let octets: [u8; 4] = data.try_into().ok()?;
            found.push(Ipv4Addr::from(octets));
        }
        at += 10 + len;
    }
    Some(found)
}

/// The offset just past the name at `at`. A compression pointer ends a name.
fn skip_name(reply: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *reply.get(at)?;
        match len {
            0 => return Some(at + 1),
            0xC0.. => return Some(at + 2),
            _ => at += 1 + usize::from(len),
        }
    }
}
