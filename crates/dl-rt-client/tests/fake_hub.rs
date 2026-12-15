//! Client tests against a local fake hub on 127.0.0.1 (never the live RT hub).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use dl_config::Config;
use dl_rt_client::{Error, RtClient, RtConfig, TestRun};

/// Serves the queued replies one per request; returns the URL and the raw requests seen.
fn hub(replies: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(replies.into_iter().collect::<VecDeque<_>>()));
    let (s2, q2) = (seen.clone(), queue);
    thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let (s3, q3) = (s2.clone(), q2.clone());
            thread::spawn(move || {
                loop {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, len) = loop {
                        let n = conn.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .map_or(0, |v| v.trim().parse().unwrap_or(0));
                            break (i + 4, len);
                        }
                    };
                    while buf.len() < head_end + len {
                        let n = conn.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    s3.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    let (status, body) = q3
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or((500, String::new()));
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if conn.write_all(resp.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, seen)
}

fn mcp(text: &str) -> (u16, String) {
    let t = dl_json::to_string(&dl_json::Value::from(text));
    (
        200,
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[{{"type":"text","text":{t}}}]}}}}"#
        ),
    )
}

fn client(url: &str) -> RtClient {
    RtClient::direct(RtConfig {
        url: url.to_owned(),
        headers: vec![("Authorization".into(), "Bearer tok".into())],
        timeout: std::time::Duration::from_secs(5),
    })
    .unwrap()
}

#[test]
fn requests_decode_and_send_auth_and_code() {
    let body = r#"{"result":{"items":[{"id":7,"code":"RT-7","title":"T","status":"approved","project_id":"p","acceptance_criteria":"- one\n* two\n"}]}}"#;
    let (url, seen) = hub(vec![mcp(body)]);
    let list = client(&url).requests(&["approved"]).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].id.as_str(), list[0].code.as_str()), ("7", "RT-7"));
    assert_eq!(list[0].criteria, ["one", "two"]);
    let req = seen.lock().unwrap()[0].clone();
    assert!(
        req.to_ascii_lowercase()
            .contains("authorization: bearer tok")
    );
    assert!(req.contains("rt.list_requests"));
    assert!(req.contains("approved"));
}

#[test]
fn paged_reply_is_joined() {
    let p1 = r#"{"part":"{\"result\":[{\"id\":\"a\",","next_cursor":"c1","total_chars":50}"#;
    let p2 = r#"{"part":"\"name\":\"N\",\"repo_path\":\"/r\"}]}","next_cursor":""}"#;
    let (url, seen) = hub(vec![mcp(p1), mcp(p2)]);
    let ps = client(&url).projects().unwrap();
    assert_eq!(
        (
            ps[0].id.as_str(),
            ps[0].name.as_str(),
            ps[0].repo_path.as_str()
        ),
        ("a", "N", "/r")
    );
    assert!(seen.lock().unwrap()[1].contains("c1"));
}

#[test]
fn confirm_sends_tests_and_comment_escapes_text() {
    let (url, seen) = hub(vec![mcp("null"), mcp("null")]);
    let c = client(&url);
    c.confirm(
        "RT-1",
        "ok",
        Some(&TestRun {
            command: "cargo test".into(),
            passed: 3,
            failed: 0,
        }),
    )
    .unwrap();
    c.comment("RT-1", "say \"hi\"\nnow").unwrap();
    let s = seen.lock().unwrap();
    assert!(s[0].contains("confirm_delivery") && s[0].contains("cargo test"));
    assert!(s[1].contains("add_comment"));
}

#[test]
fn errors_are_typed() {
    let (url, _) = hub(vec![
        (503, String::new()),
        (
            200,
            r#"{"jsonrpc":"2.0","id":1,"error":{"message":"nope"}}"#.into(),
        ),
        (
            200,
            r#"{"result":{"isError":true,"content":[{"text":"boom"}]}}"#.into(),
        ),
    ]);
    let c = client(&url);
    assert!(matches!(c.projects(), Err(Error::Status(503))));
    assert!(matches!(c.projects(), Err(Error::Hub(m)) if m == "nope"));
    assert!(matches!(c.projects(), Err(Error::Hub(m)) if m == "boom"));
}

#[test]
fn sse_reply_is_read() {
    let sse =
        "event: message\ndata: {\"result\":{\"content\":[{\"text\":\"{\\\"result\\\":[]}\"}]}}\n\n"
            .to_owned();
    let (url, _) = hub(vec![(200, sse)]);
    assert!(client(&url).projects().unwrap().is_empty());
}

#[test]
fn config_sources_and_token_expiry() {
    let dir = std::env::temp_dir().join(format!("dl-rt-client-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("claude.json");
    std::fs::write(&f, r#"{"mcpServers":{"rt":{"url":"http://127.0.0.1:1/mcp","headers":{"Authorization":"Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJleHAiOjQxMDI0NDQ4MDB9.c2ln"}}}}"#).unwrap();
    let cfg = RtConfig::from_claude_json(&f).unwrap();
    assert_eq!(cfg.token_expires_at(), Some(4_102_444_800));
    assert!(!format!("{cfg:?}").contains("Bearer"));
    std::fs::write(&f, "{}").unwrap();
    assert!(matches!(
        RtConfig::from_claude_json(&f),
        Err(Error::Config(_))
    ));
    std::fs::remove_dir_all(&dir).unwrap();

    let mut c = Config::new();
    assert!(RtConfig::from_config(&c).is_err());
    c.set("rt.url", "http://127.0.0.1:1/mcp");
    c.set("rt.token", "abc");
    let cfg = RtConfig::from_config(&c).unwrap();
    assert_eq!(cfg.headers[0].1, "Bearer abc");
    assert_eq!(cfg.token_expires_at(), None);
}
