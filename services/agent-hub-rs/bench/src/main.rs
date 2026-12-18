//! `hubbench HOST:PORT PATH N [HEADER:VALUE]`: N sequential keep-alive GETs; prints the status, the
//! Content-Type and Cache-Control, the body length and sha256 of the last response, and the median and p95 latency in microseconds.
use dl_hash::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Instant;

struct Reply {
    status: u16,
    ctype: String,
    cache: String,
    body: Vec<u8>,
}

fn get(r: &mut BufReader<TcpStream>, host: &str, path: &str, extra: &str) -> std::io::Result<Reply> {
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept-Encoding: identity\r\n{extra}\r\n");
    r.get_mut().write_all(req.as_bytes())?;
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let (mut len, mut chunked, mut ctype, mut cache) = (None, false, String::new(), String::new());
    loop {
        line.clear();
        r.read_line(&mut line)?;
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim().to_string();
            match k.to_ascii_lowercase().as_str() {
                "content-length" => len = v.parse::<usize>().ok(),
                "transfer-encoding" => chunked = v.eq_ignore_ascii_case("chunked"),
                "content-type" => ctype = v,
                "cache-control" => cache = v,
                _ => {}
            }
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            r.read_line(&mut line)?;
            let n = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if n == 0 {
                line.clear();
                r.read_line(&mut line)?;
                break;
            }
            let mut buf = vec![0; n];
            r.read_exact(&mut buf)?;
            body.extend_from_slice(&buf);
            let mut crlf = [0; 2];
            r.read_exact(&mut crlf)?;
        }
    } else if let Some(n) = len {
        body = vec![0; n];
        r.read_exact(&mut body)?;
    }
    Ok(Reply { status, ctype, cache, body })
}

fn main() -> std::io::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (host, path) = (&a[1], &a[2]);
    let n: usize = a[3].parse().expect("N");
    let extra = a.get(4).map(|h| format!("{h}\r\n")).unwrap_or_default();
    let mut r = BufReader::new(TcpStream::connect(host)?);
    let mut times = Vec::with_capacity(n);
    let mut last = get(&mut r, host, path, &extra)?; // warm-up, not timed
    for _ in 0..n {
        let t = Instant::now();
        last = get(&mut r, host, path, &extra)?;
        times.push(t.elapsed().as_micros());
    }
    times.sort_unstable();
    let mut h = Sha256::default();
    h.update(&last.body);
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    println!(
        "{path} status={} type={:?} cache={:?} bytes={} sha256={hex} n={n} median_us={} p95_us={} min_us={}",
        last.status,
        last.ctype,
        last.cache,
        last.body.len(),
        times[n / 2],
        times[(n * 95 / 100).min(n - 1)],
        times[0]
    );
    Ok(())
}
