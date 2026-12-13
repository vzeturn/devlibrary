//! Signed calls to the hub (PROTOCOL.md §1–§2), with fallback hosts and clock-skew repair.

use std::sync::RwLock;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use dl_json::{Value, json};

use crate::command::{Command, CommandResult};
use crate::config::RemoteConfig;
use crate::identity::{Identity, public_key_b64};
use crate::report::ProblemReport;
use crate::{Error, now};

/// Where a self-test run is uploaded (agent-hub `routes/agent.ts`).
pub const SELFTEST_PATH: &str = "/v1/agent/selftest";

/// Where `collect_diagnostics` uploads its zip (agent-hub `routes/agent.ts`).
pub const DIAGNOSTICS_PATH: &str = "/v1/agent/diagnostics";
/// Structure-only schema snapshot upload (RT-1215).
pub const SCHEMA_PATH: &str = "/v1/agent/schema-snapshot";

/// Where an enrolled agent takes another product's code (PROTOCOL.md §2, RT-0298).
pub const ATTACH_PATH: &str = "/v1/attach";

const JSON: &str = "application/json";

/// Sends one HTTP request. The runtime uses [`HttpTransport`]; tests use a fake.
pub trait Transport: Send + Sync {
    /// Sends `method url` with the headers and body; returns status and body. Errors are
    /// transport failures only (a 4xx/5xx answer is `Ok`).
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), Error>;
}

/// [`Transport`] over `dl_http::Client` (not available on `wasm32-unknown-unknown`).
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub struct HttpTransport {
    client: dl_http::Client,
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl HttpTransport {
    /// A client with agent timeouts and a 200 MiB body limit (update artifacts).
    pub fn new() -> HttpTransport {
        HttpTransport::with_timeout(std::time::Duration::from_secs(120))
    }

    /// The same client with a shorter request timeout (self-test probes).
    pub fn with_timeout(timeout: std::time::Duration) -> HttpTransport {
        let options = dl_http::ClientOptions {
            timeout: Some(timeout),
            connect_timeout: Some(timeout.min(std::time::Duration::from_secs(10))),
            max_body: 200 * 1024 * 1024,
            user_agent: Some(format!("dl-agent/{}", crate::agent_version())),
            max_redirects: 3,
            proxy: crate::proxy::current().proxy.clone(),
            ..dl_http::ClientOptions::default()
        };
        HttpTransport {
            client: dl_http::Client::with_options(options),
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Default for HttpTransport {
    fn default() -> HttpTransport {
        HttpTransport::new()
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Transport for HttpTransport {
    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), Error> {
        let m = match method {
            "GET" => dl_http::Method::Get,
            "POST" => dl_http::Method::Post,
            other => return Err(Error::Transport(format!("unsupported method {other}"))),
        };
        let url = dl_http::Url::parse(url).map_err(|e| Error::Transport(e.to_string()))?;
        let mut req = dl_http::Request::new(m, url);
        for (k, v) in headers {
            req = req
                .with_header(k, v)
                .map_err(|e| Error::Transport(e.to_string()))?;
        }
        if method == "POST" {
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                req = req
                    .with_header("Content-Type", JSON)
                    .map_err(|e| Error::Transport(e.to_string()))?;
            }
            req = req.with_body(body.to_vec());
        }
        let resp = self
            .client
            .request(&req)
            .map_err(|e| Error::Transport(e.to_string()))?;
        Ok((resp.status.as_u16(), resp.body))
    }
}

/// The hub's error code (`{"error":"revoked"}`) of a failed call.
pub fn error_code(e: &Error) -> Option<String> {
    match e {
        Error::Status { body, .. } => dl_json::parse(body)
            .ok()?
            .get("error")?
            .as_str()
            .map(str::to_string),
        _ => None,
    }
}

/// What the hub answered to an enrolment.
#[derive(Debug)]
pub struct Enrolled {
    /// The new identity (save it).
    pub identity: Identity,
    /// Assigned channel.
    pub channel: String,
    /// First configuration.
    pub config: Option<RemoteConfig>,
}

/// What the hub answered to an attach ([`HubClient::attach`]).
#[derive(Debug)]
pub struct Attached {
    /// The agent's config after the merge (`None` when the hub sent none).
    pub config: Option<RemoteConfig>,
    /// The module sections the code carried, e.g. `["pda-sync"]`.
    pub attached: Vec<String>,
}

/// Shortest heartbeat interval the agent accepts: the hub asks for 5 s from a canary agent on
/// probation (PROTOCOL.md §5.1); agents up to 1.3.x floor it at 10 s.
pub const MIN_HEARTBEAT_SECONDS: u64 = 5;

/// What the hub answered to a heartbeat.
#[derive(Clone, Debug, PartialEq)]
pub struct HeartbeatAnswer {
    /// Hub clock.
    pub server_time: u64,
    /// Channel the hub assigns.
    pub channel: String,
    /// Next heartbeat interval.
    pub heartbeat_seconds: u64,
    /// Newer configuration, if any.
    pub config: Option<RemoteConfig>,
    /// Commands to run.
    pub commands: Vec<Command>,
    /// A newer release exists on the agent's channel.
    pub update_check: bool,
    /// The hub's host list, primary first, as sent (checked by [`crate::hub_urls::accept`]).
    pub hub_urls: Option<Value>,
}

impl HeartbeatAnswer {
    fn from_json(v: &Value) -> Result<HeartbeatAnswer, Error> {
        let config = match v.get("config") {
            Some(c) if !c.is_null() => Some(RemoteConfig::from_json(c)?),
            _ => None,
        };
        Ok(HeartbeatAnswer {
            server_time: v.get("server_time").and_then(Value::as_u64).unwrap_or(0),
            channel: v
                .get("channel")
                .and_then(Value::as_str)
                .unwrap_or("stable")
                .to_string(),
            heartbeat_seconds: v
                .get("heartbeat_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .clamp(MIN_HEARTBEAT_SECONDS, 3600),
            config,
            commands: v
                .get("commands")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Command::from_json).collect())
                .unwrap_or_default(),
            update_check: v
                .get("update_check")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            hub_urls: v.get("hub_urls").filter(|u| !u.is_null()).cloned(),
        })
    }
}

fn truncate(s: &[u8]) -> String {
    let text = String::from_utf8_lossy(s);
    text.chars().take(500).collect()
}

fn join(base: &str, path: &str) -> String {
    format!("{}{path}", base.trim_end_matches('/'))
}

/// The path and query a request signature covers.
fn path_and_query(url: &str) -> Result<String, Error> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let start = after_scheme
        .find('/')
        .ok_or_else(|| Error::Config(format!("URL without path: {url}")))?;
    let pq = &after_scheme[start..];
    Ok(pq.split('#').next().unwrap_or(pq).to_string())
}

/// Calls the hub as one enrolled agent.
pub struct HubClient {
    transport: Box<dyn Transport>,
    identity: Identity,
    urls: RwLock<Vec<String>>,
    preferred: AtomicUsize,
    skew: AtomicI64,
}

impl HubClient {
    /// A client for an enrolled agent.
    pub fn new(transport: Box<dyn Transport>, identity: Identity) -> HubClient {
        HubClient {
            transport,
            urls: RwLock::new(identity.hub_urls.clone()),
            identity,
            preferred: AtomicUsize::new(0),
            skew: AtomicI64::new(0),
        }
    }

    /// The identity requests are signed with.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The hub hosts in use, primary first.
    pub fn hub_urls(&self) -> Vec<String> {
        self.urls.read().map(|u| u.clone()).unwrap_or_default()
    }

    /// The host the last successful call went to.
    pub fn current_url(&self) -> Option<String> {
        let urls = self.hub_urls();
        let at = self.preferred.load(Ordering::Relaxed);
        urls.get(at % urls.len().max(1)).cloned()
    }

    /// Replaces the host list (from a hub answer); the host in use stays preferred when it
    /// is still listed. `false` when the list did not change.
    pub fn set_hub_urls(&self, urls: Vec<String>) -> bool {
        let current = self.current_url();
        let Ok(mut held) = self.urls.write() else {
            return false;
        };
        if *held == urls || urls.is_empty() {
            return false;
        }
        let at = current
            .and_then(|c| urls.iter().position(|u| *u == c))
            .unwrap_or(0);
        *held = urls;
        self.preferred.store(at, Ordering::Relaxed);
        true
    }

    /// Hub clock minus local clock, learnt from `clock_skew` answers and heartbeats.
    pub fn skew(&self) -> i64 {
        self.skew.load(Ordering::Relaxed)
    }

    /// Records the hub clock (from a heartbeat answer).
    pub fn observe_server_time(&self, server_time: u64) {
        if server_time > 0 {
            self.skew
                .store(server_time as i64 - now() as i64, Ordering::Relaxed);
        }
    }

    fn hub_now(&self) -> u64 {
        (now() as i64 + self.skew()).max(0) as u64
    }

    fn signed_once(
        &self,
        method: &str,
        url: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<(u16, Vec<u8>), Error> {
        let mut headers =
            self.identity
                .sign(method, &path_and_query(url)?, body, self.hub_now())?;
        if method == "POST" {
            headers.push(("Content-Type", content_type.to_string()));
        }
        self.transport.send(method, url, &headers, body)
    }

    /// One signed call to `url`, retried once after a `clock_skew` answer.
    fn signed_url(
        &self,
        method: &str,
        url: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<Vec<u8>, Error> {
        let (mut code, mut resp) = self.signed_once(method, url, body, content_type)?;
        if code == 401
            && let Ok(v) = dl_json::parse_slice(&resp)
            && v.get("error").and_then(Value::as_str) == Some("clock_skew")
            && let Some(t) = v.get("server_time").and_then(Value::as_u64)
        {
            self.observe_server_time(t);
            (code, resp) = self.signed_once(method, url, body, content_type)?;
        }
        if (200..300).contains(&code) {
            Ok(resp)
        } else {
            Err(Error::Status {
                code,
                body: truncate(&resp),
            })
        }
    }

    /// A signed call to `path` on the first hub that answers; fallback hosts are tried on
    /// transport errors and 5xx answers, and the one that worked is used first next time.
    fn call(&self, method: &str, path: &str, body: &[u8]) -> Result<Vec<u8>, Error> {
        self.call_as(method, path, body, JSON)
    }

    /// [`Self::call`] with another body type.
    fn call_as(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<Vec<u8>, Error> {
        let urls = &self.hub_urls();
        let first = self.preferred.load(Ordering::Relaxed) % urls.len().max(1);
        let mut last = Error::Config("no hub URL".into());
        for i in 0..urls.len() {
            let idx = (first + i) % urls.len();
            match self.signed_url(method, &join(&urls[idx], path), body, content_type) {
                Ok(r) => {
                    self.preferred.store(idx, Ordering::Relaxed);
                    return Ok(r);
                }
                Err(
                    e @ (Error::Transport(_)
                    | Error::Status {
                        code: 500..=599, ..
                    }),
                ) => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        let resp = self.call("POST", path, dl_json::to_string(body).as_bytes())?;
        Ok(dl_json::parse_slice(&resp)?)
    }

    /// `POST /v1/heartbeat`.
    pub fn heartbeat(&self, body: &Value) -> Result<HeartbeatAnswer, Error> {
        let a = HeartbeatAnswer::from_json(&self.post("/v1/heartbeat", body)?)?;
        self.observe_server_time(a.server_time);
        Ok(a)
    }

    /// `POST /v1/attach`: takes another product's one-time code on this identity; the hub
    /// merges the code's modules into the config and answers it. A 404 `not_found` is a hub
    /// older than the route.
    pub fn attach(&self, code: &str) -> Result<Attached, Error> {
        let v = self.post(ATTACH_PATH, &json!({"code": code}))?;
        let config = match v.get("config") {
            Some(c) if c.get("version").and_then(Value::as_u64).unwrap_or(0) > 0 => {
                Some(RemoteConfig::from_json(c)?)
            }
            _ => None,
        };
        let attached = v
            .get("attached")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(Attached { config, attached })
    }

    /// `POST /v1/reports`; returns how many the hub accepted.
    pub fn reports(&self, reports: &[ProblemReport], hostname: &str) -> Result<u64, Error> {
        let version = crate::agent_version().to_string();
        let items: Vec<Value> = reports
            .iter()
            .map(|r| r.to_json(&version, std::env::consts::OS, hostname))
            .collect();
        let v = self.post("/v1/reports", &json!({"reports": items}))?;
        Ok(v.get("accepted").and_then(Value::as_u64).unwrap_or(0))
    }

    /// Uploads one self-test run to [`SELFTEST_PATH`]. `Ok(false)` when the hub answers 404
    /// (a hub older than the route): callers log it and go on.
    pub fn selftest(&self, run: &Value) -> Result<bool, Error> {
        let body = dl_json::to_string(run);
        match self.call("POST", SELFTEST_PATH, body.as_bytes()) {
            Ok(_) => Ok(true),
            Err(Error::Status { code: 404, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Uploads one schema snapshot body (`dl_agent_schema::upload_body`) to [`SCHEMA_PATH`].
    /// `Ok(false)` when the hub answers 404 (a hub older than the route).
    pub fn schema_snapshot(&self, body: &str) -> Result<bool, Error> {
        match self.call("POST", SCHEMA_PATH, body.as_bytes()) {
            Ok(_) => Ok(true),
            Err(Error::Status { code: 404, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Uploads a `collect_diagnostics` zip to [`DIAGNOSTICS_PATH`]; returns the hub's
    /// `{id, key, size, sha256}`.
    pub fn upload_diagnostics(&self, zip: &[u8], command_id: &str) -> Result<Value, Error> {
        let path = format!(
            "{DIAGNOSTICS_PATH}?command_id={}",
            dl_http::encode_query_component(command_id)
        );
        let v = dl_json::parse_slice(&self.call_as("POST", &path, zip, "application/zip")?)?;
        if v.get("key").and_then(Value::as_str).is_none() {
            return Err(Error::Json(
                "the hub's diagnostics answer has no key".into(),
            ));
        }
        Ok(v)
    }

    /// `POST /v1/commands/{id}/result`.
    pub fn command_result(&self, r: &CommandResult) -> Result<(), Error> {
        let id = dl_http::encode_path_segment(&r.id);
        self.post(&format!("/v1/commands/{id}/result"), &r.body())
            .map(|_| ())
    }

    /// `GET /v1/releases/{product}/{channel}`: the manifest text, `None` when there is no
    /// release.
    pub fn manifest(&self, product: &str, channel: &str) -> Result<Option<String>, Error> {
        self.manifest_kind(product, channel, None)
    }

    /// [`HubClient::manifest`] of one package kind of a 2.x line (`?kind=launcher|content`,
    /// ADR 0016); `None` is the payload line.
    pub fn manifest_kind(
        &self,
        product: &str,
        channel: &str,
        kind: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let mut path = format!(
            "/v1/releases/{}/{}",
            dl_http::encode_path_segment(product),
            dl_http::encode_path_segment(channel)
        );
        if let Some(kind) = kind {
            path.push_str("?kind=");
            path.push_str(&dl_http::encode_query_component(kind));
        }
        match self.call("GET", &path, b"") {
            Ok(b) => String::from_utf8(b)
                .map(Some)
                .map_err(|_| Error::Manifest("manifest is not UTF-8".into())),
            Err(Error::Status { code: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Downloads an artifact. URLs on one of the agent's hubs are signed (the hub serves
    /// artifacts to enrolled agents only); other URLs are fetched as they are. Integrity
    /// comes from the signed manifest either way; `no-cache` keeps a CDN from serving a stale
    /// copy that would then fail the hash check.
    pub fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        let on_hub = self
            .hub_urls()
            .iter()
            .any(|h| url.starts_with(&format!("{}/", h.trim_end_matches('/'))));
        if on_hub {
            return self.signed_url("GET", url, b"", JSON);
        }
        let headers = [("Cache-Control", "no-cache".to_string())];
        let (code, body) = self.transport.send("GET", url, &headers, b"")?;
        if (200..300).contains(&code) {
            Ok(body)
        } else {
            Err(Error::Status {
                code,
                body: truncate(&body),
            })
        }
    }
}

/// Enrols this machine with a one-time code (`POST /v1/enroll`, unsigned) and returns the
/// identity to save. Hub URLs are tried in order.
pub fn enroll(
    transport: &dyn Transport,
    hub_urls: &[String],
    code: &str,
    modules: &[String],
) -> Result<Enrolled, Error> {
    let key = crate::identity::generate_key()?;
    let body = json!({
        "code": code, "public_key": public_key_b64(&key), "hostname": hostname(),
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "version": crate::agent_version().to_string(), "modules": modules.to_vec(),
    });
    let bytes = dl_json::to_string(&body);
    let mut last = Error::Config("no hub URL".into());
    for base in hub_urls {
        match transport.send("POST", &join(base, "/v1/enroll"), &[], bytes.as_bytes()) {
            Ok((code, resp)) if (200..300).contains(&code) => {
                let v = dl_json::parse_slice(&resp)?;
                let s = |k: &str| {
                    v.get(k)
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .ok_or_else(|| Error::Json(format!("enroll answer without {k}")))
                };
                // The hub's own list (PROTOCOL §2.1) when it sends one, else what was given.
                let accepted = v
                    .get("hub_urls")
                    .map(|o| crate::hub_urls::accept(o, base))
                    .unwrap_or_default();
                if !accepted.ignored.is_empty() {
                    dl_log::warn!("hub hosts outside the allowlist ignored"; hub_urls = %accepted.ignored.join(", "));
                }
                let urls = accepted.urls.unwrap_or_else(|| hub_urls.to_vec());
                let identity =
                    Identity::new(&s("agent_id")?, &s("tenant")?, &s("site")?, urls, key);
                let config = match v.get("config") {
                    Some(c) if c.get("version").and_then(Value::as_u64).unwrap_or(0) > 0 => {
                        Some(RemoteConfig::from_json(c)?)
                    }
                    _ => None,
                };
                return Ok(Enrolled {
                    identity,
                    channel: s("channel").unwrap_or_else(|_| "stable".into()),
                    config,
                });
            }
            Ok((code, resp)) if code < 500 => {
                return Err(Error::Status {
                    code,
                    body: truncate(&resp),
                });
            }
            Ok((code, resp)) => {
                last = Error::Status {
                    code,
                    body: truncate(&resp),
                }
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// This machine's name (`COMPUTERNAME` / `HOSTNAME` / `/etc/hostname`).
pub fn hostname() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(var)
            && !h.trim().is_empty()
        {
            return h.trim().to_string();
        }
    }
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
#[path = "hub_tests.rs"]
pub(crate) mod tests_support;

#[cfg(test)]
#[path = "hub_failover_tests.rs"]
mod failover_tests;
