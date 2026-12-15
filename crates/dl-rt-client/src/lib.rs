#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod types;
mod wire;

use std::fmt;
use std::path::Path;
use std::time::Duration;

use dl_config::Config;
use dl_http::{Client, ClientOptions, Method, Proxy, Request, Url};
use dl_json::{Map, Value};

pub use types::{Project, RtRequest, TestRun};

/// A failed RT call.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Configuration is missing or unreadable.
    Config(String),
    /// The transport failed.
    Http(dl_http::Error),
    /// The hub answered a non-2xx status.
    Status(u16),
    /// The reply was not the expected JSON-RPC / MCP shape.
    Protocol(String),
    /// The hub reported a tool error.
    Hub(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(s) => write!(f, "rt config: {s}"),
            Error::Http(e) => write!(f, "rt: {e}"),
            Error::Status(c) => write!(f, "rt: HTTP {c}"),
            Error::Protocol(s) => write!(f, "rt reply: {s}"),
            Error::Hub(s) => write!(f, "rt: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<dl_http::Error> for Error {
    fn from(e: dl_http::Error) -> Error {
        Error::Http(e)
    }
}

/// Where the hub is and how to authenticate. `Debug` hides header values.
#[derive(Clone)]
pub struct RtConfig {
    /// MCP endpoint URL.
    pub url: String,
    /// Extra headers sent with every call (for example `Authorization`).
    pub headers: Vec<(String, String)>,
    /// Deadline of one HTTP call.
    pub timeout: Duration,
}

impl fmt::Debug for RtConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("RtConfig")
            .field("url", &self.url)
            .field("headers", &names)
            .finish()
    }
}

impl RtConfig {
    /// Reads `mcpServers.rt` (`url`, `headers`) of a Claude Code config file.
    ///
    /// # Errors
    /// [`Error::Config`] when unreadable, not JSON, or without `mcpServers.rt.url`.
    pub fn from_claude_json(path: impl AsRef<Path>) -> Result<RtConfig, Error> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        let v =
            dl_json::parse(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        let s = v
            .pointer("/mcpServers/rt")
            .ok_or_else(|| Error::Config(format!("{}: no mcpServers.rt", path.display())))?;
        let url = s
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| Error::Config(format!("{}: no mcpServers.rt.url", path.display())))?;
        let mut headers = Vec::new();
        if let Some(h) = s.get("headers").and_then(Value::as_object) {
            for (k, val) in h.iter() {
                if let Some(val) = val.as_str() {
                    headers.push((k.to_owned(), val.to_owned()));
                }
            }
        }
        Ok(RtConfig {
            url: url.to_owned(),
            headers,
            timeout: Duration::from_secs(25),
        })
    }

    /// Reads `rt.url`, `rt.token` (sent as a Bearer header) and `rt.timeout_secs` from a [`Config`].
    ///
    /// # Errors
    /// [`Error::Config`] when `rt.url` is missing or `rt.timeout_secs` is not a number.
    pub fn from_config(cfg: &Config) -> Result<RtConfig, Error> {
        let url = cfg
            .require("rt.url")
            .map_err(|e| Error::Config(e.to_string()))?
            .to_owned();
        let mut headers = Vec::new();
        if let Some(t) = cfg.get("rt.token").filter(|t| !t.is_empty()) {
            headers.push(("Authorization".to_owned(), format!("Bearer {t}")));
        }
        let secs = cfg
            .get_u64("rt.timeout_secs")
            .map_err(|e| Error::Config(e.to_string()))?
            .unwrap_or(25);
        Ok(RtConfig {
            url,
            headers,
            timeout: Duration::from_secs(secs),
        })
    }

    /// The `exp` (unix seconds) of the Bearer token if it is a JWT, without verifying it.
    pub fn token_expires_at(&self) -> Option<u64> {
        let (_, auth) = self
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))?;
        let token = auth.strip_prefix("Bearer ")?;
        dl_jwt::decode_unverified(token).ok()?.claims.exp
    }
}

/// The RT hub client.
pub struct RtClient {
    cfg: RtConfig,
    url: Url,
    http: Client,
}

const MAX_PAGES: usize = 400;

impl RtClient {
    /// A client with its own HTTP connection pool (system proxy settings honoured).
    ///
    /// # Errors
    /// [`Error::Config`] when the URL is invalid.
    pub fn new(cfg: RtConfig) -> Result<RtClient, Error> {
        let http = Client::with_options(ClientOptions {
            timeout: Some(cfg.timeout),
            user_agent: Some(concat!("dl-rt-client/", env!("CARGO_PKG_VERSION")).to_owned()),
            ..ClientOptions::default()
        });
        RtClient::with_client(cfg, http)
    }

    /// A client without any proxy (loopback tests, fixed networks).
    ///
    /// # Errors
    /// As [`RtClient::new`].
    pub fn direct(cfg: RtConfig) -> Result<RtClient, Error> {
        let http = Client::with_options(ClientOptions {
            timeout: Some(cfg.timeout),
            proxy: Proxy::None,
            ..ClientOptions::default()
        });
        RtClient::with_client(cfg, http)
    }

    /// A client over a caller-supplied HTTP client.
    ///
    /// # Errors
    /// As [`RtClient::new`].
    pub fn with_client(cfg: RtConfig, http: Client) -> Result<RtClient, Error> {
        let url = Url::parse(&cfg.url).map_err(|e| Error::Config(format!("rt url: {e}")))?;
        Ok(RtClient { cfg, url, http })
    }

    /// Runs one JS snippet on the hub and returns its JSON result (envelope removed).
    ///
    /// # Errors
    /// Transport, status, protocol or hub-reported errors.
    pub fn run(&self, code: &str) -> Result<Value, Error> {
        let mut args = Map::new();
        args.insert("code", Value::from(code));
        let mut all = String::new();
        for page in 0..=MAX_PAGES {
            let text = self.call(&args)?;
            match wire::page_of(&text) {
                Some((part, cursor)) => {
                    all.push_str(&part);
                    match cursor {
                        Some(c) => {
                            if page == MAX_PAGES {
                                return Err(Error::Protocol("too many pages".to_owned()));
                            }
                            args = Map::new();
                            args.insert("cursor", Value::from(c.as_str()));
                        }
                        None => break,
                    }
                }
                None => {
                    all.push_str(&text);
                    break;
                }
            }
        }
        let v = dl_json::parse(&all).map_err(|e| Error::Protocol(e.to_string()))?;
        Ok(wire::unwrap_result(v))
    }

    fn call(&self, args: &Map) -> Result<String, Error> {
        let mut params = Map::new();
        params.insert("name", Value::from("run"));
        params.insert("arguments", Value::Object(args.clone()));
        let mut body = Map::new();
        body.insert("jsonrpc", Value::from("2.0"));
        body.insert("id", Value::from(1u64));
        body.insert("method", Value::from("tools/call"));
        body.insert("params", Value::Object(params));
        let payload = dl_json::to_string(&Value::Object(body));
        let mut req = Request::new(Method::Post, self.url.clone()).with_body(payload.into_bytes());
        for (k, v) in &self.cfg.headers {
            req = req.with_header(k, v)?;
        }
        req = req
            .with_header("Content-Type", "application/json")?
            .with_header("Accept", "application/json, text/event-stream")?;
        let res = self.http.request(&req)?;
        dl_log::debug!("rt call"; status = res.status.as_u16(), bytes = res.body.len());
        if !res.is_success() {
            return Err(Error::Status(res.status.as_u16()));
        }
        wire::reply_text(res.text()?)
    }

    /// Projects with a repository path.
    ///
    /// # Errors
    /// As [`RtClient::run`].
    pub fn projects(&self) -> Result<Vec<Project>, Error> {
        let v = self.run("return await rt.list_projects({})")?;
        Ok(v.as_array()
            .map(|a| a.iter().map(Project::from_json).collect())
            .unwrap_or_default())
    }

    /// Requests with any of the given statuses (summary fields).
    ///
    /// # Errors
    /// As [`RtClient::run`].
    pub fn requests(&self, statuses: &[&str]) -> Result<Vec<RtRequest>, Error> {
        let st = dl_json::to_string(&Value::Array(
            statuses.iter().map(|s| Value::from(*s)).collect(),
        ));
        let code = format!(
            "return await rt.list_requests({{status:{st},fields:['code','title','status','priority','project_id','waiting_on','waiting_until','updated_at'],limit:200,exclude_paused:true}})"
        );
        let v = self.run(&code)?;
        Ok(v.get("items")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(RtRequest::from_json).collect())
            .unwrap_or_default())
    }

    /// One request in full.
    ///
    /// # Errors
    /// As [`RtClient::run`].
    pub fn get(&self, id: &str) -> Result<RtRequest, Error> {
        let v = self.run(&format!("return await rt.get_request({{id:{}}})", js(id)))?;
        Ok(RtRequest::from_json(&v))
    }

    /// Adds a comment.
    ///
    /// # Errors
    /// As [`RtClient::run`].
    pub fn comment(&self, id: &str, text: &str) -> Result<(), Error> {
        self.run(&format!(
            "return await rt.add_comment({{id:{},body:{}}})",
            js(id),
            js(text)
        ))
        .map(|_| ())
    }

    /// Closes a delivered request as accepted.
    ///
    /// # Errors
    /// As [`RtClient::run`].
    pub fn confirm(
        &self,
        id: &str,
        verification: &str,
        tests: Option<&TestRun>,
    ) -> Result<(), Error> {
        let mut a = Map::new();
        a.insert("id", Value::from(id));
        a.insert("verification", Value::from(verification));
        if let Some(t) = tests {
            a.insert("tests", t.to_json());
        }
        self.run(&format!(
            "return await rt.confirm_delivery({})",
            dl_json::to_string(&Value::Object(a))
        ))
        .map(|_| ())
    }
}

fn js(s: &str) -> String {
    dl_json::to_string(&Value::from(s))
}
