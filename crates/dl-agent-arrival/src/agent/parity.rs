//! Sync-parity report of the hotel agent (RT-3799; port of the .NET agent's
//! `SyncParityAgentReporter` and `SyncParityChecksum`, contract
//! `docs/SYNC_PARITY.md` of request-tracking).
//!
//! Every PMS write the agent applied carries a cloud-made [`ParityTag`] (data type, the write's
//! idempotency key, the cloud time of the write). The idempotency journal keeps the tag with the
//! applied write; every 5 minutes the reporter counts the tagged writes of the last 24 hours per
//! data type (`arrivals`, `guests`), hashes `<key>|<t>` lines and posts count, hash and newest
//! time to the hub. Only keys and times enter the report: never guest names or other content.

use std::sync::Arc;
use std::time::Duration;

use dl_hash::{Digest, Sha256};
use dl_http::{Client, ClientOptions, Request, encode_path_segment};
use dl_json::Value;
use dl_time::OffsetDateTime;
use dl_winsvc::StopSignal;

use crate::agent::cloud::{check_base_url, proxy};
use crate::agent::journal::Journal;
use crate::stj;

/// The report cadence and the cut-off granularity (5 minutes).
pub const TICK_MS: i64 = 5 * 60 * 1000;
/// How far back a report counts (24 hours): the hub compares count and hash with the cloud's
/// report of the same cut-off, which counts `(asOf - Horizon, asOf]` with
/// `SyncParityChecksum.Horizon = 24 h` (azolo-checkinonline
/// `MM.Arrival.Sync.Contracts/SyncParity/SyncParityChecksum.cs:19`). The journal keeps 48 h.
pub const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// The data type of check-in writes.
pub const DATA_TYPE_ARRIVALS: &str = "arrivals";
/// The data type of guest profile writes.
pub const DATA_TYPE_GUESTS: &str = "guests";
/// The data types every report carries, in report order.
pub const DATA_TYPES: [&str; 2] = [DATA_TYPE_ARRIVALS, DATA_TYPE_GUESTS];
/// The hub module of this report.
pub const MODULE: &str = "checkin";
/// The hub project the report belongs to (the path segment before the key).
pub const DEFAULT_PROJECT: &str = "azolo-checkin";
/// The error code of a data type the ledger could not produce.
pub const ERR_LEDGER_READ_FAILED: &str = "ledger_read_failed";
/// Tries per report before the next cycle.
pub const MAX_ATTEMPTS: u32 = 3;
const MAX_KEY_LEN: usize = 200;
const RETRY_PAUSE: Duration = Duration::from_secs(5);
const POST_TIMEOUT: Duration = Duration::from_secs(30);

/// The cloud's tenant id form: the GUID without dashes, lower case.
pub fn tenant_n_form(guid: &str) -> String {
    guid.chars()
        .filter(|c| *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// One counted record: its key and change time (UTC epoch milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The primary key (the write's idempotency key).
    pub key: String,
    /// The cloud time of the write.
    pub t: i64,
}

/// `PmsParityTag`: carried with a cloud PMS write that counts toward sync parity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityTag {
    /// `arrivals` or `guests`.
    pub data_type: String,
    /// The record key (the write's idempotency key).
    pub key: String,
    /// The cloud time of the write, epoch milliseconds.
    pub at_ms: i64,
}

/// The data type a write operation counts under; none: not ledgered.
pub fn data_type_for(operation: &str) -> Option<&'static str> {
    match operation {
        "checkin.folio" => Some(DATA_TYPE_ARRIVALS),
        "guest.upsert-profile"
        | "guest.upsert-additional-name"
        | "guest.update-by-confirmation" => Some(DATA_TYPE_GUESTS),
        _ => None,
    }
}

fn usable_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY_LEN && !key.contains(['|', '\n', '\r'])
}

impl ParityTag {
    /// Reads the `parity` member of a request.
    ///
    /// # Errors
    /// A description of the first malformed field.
    pub fn from_json(v: &Value) -> Result<ParityTag, String> {
        let m = v.as_object().ok_or("'parity' must be an object")?;
        Ok(ParityTag {
            data_type: stj::opt_str(m, "dataType")?.ok_or("'parity.dataType' is missing")?,
            key: stj::opt_str(m, "key")?.ok_or("'parity.key' is missing")?,
            at_ms: stj::opt_i64(m, "atMs")?.ok_or("'parity.atMs' is missing")?,
        })
    }

    /// Appends the tag as JSON.
    pub fn write(&self, out: &mut String) {
        out.push_str("{\"dataType\":");
        stj::escape_into(out, &self.data_type);
        out.push_str(",\"key\":");
        stj::escape_into(out, &self.key);
        out.push_str(",\"atMs\":");
        out.push_str(&self.at_ms.to_string());
        out.push('}');
    }

    /// A tag the agent keeps: it fits the write's operation and idempotency key, and its key is
    /// usable in the checksum. Anything else (an old cloud sends none) is ignored.
    pub fn accepts(&self, operation: &str, idempotency_key: &str) -> bool {
        data_type_for(operation) == Some(self.data_type.as_str())
            && self.key == idempotency_key
            && usable_key(&self.key)
    }
}

/// Records ordered by key (ordinal), one line `<key>|<ms>` each, joined with `\n`,
/// SHA-256, lowercase hex.
pub fn checksum(recs: &[Record]) -> String {
    let mut sorted: Vec<&Record> = recs.iter().collect();
    sorted.sort_by(|a, b| a.key.cmp(&b.key).then(a.t.cmp(&b.t)));
    let text = sorted
        .iter()
        .map(|r| format!("{}|{}", r.key, r.t))
        .collect::<Vec<_>>()
        .join("\n");
    dl_encoding::hex::encode(Sha256::digest(text.as_bytes()))
}

/// The last complete 5-minute boundary before `now_ms`.
pub fn cut_off(now_ms: i64) -> i64 {
    now_ms - now_ms.rem_euclid(TICK_MS) - TICK_MS
}

/// One data type's figures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// `arrivals` or `guests`.
    pub data_type: &'static str,
    /// Records counted.
    pub count: i64,
    /// Hex SHA-256 over the counted keys and times.
    pub checksum: String,
    /// The newest counted change time, epoch milliseconds.
    pub latest_change_at: Option<i64>,
    /// Set when the figures could not be produced.
    pub error_code: &'static str,
}

/// The figures of the records with `as_of - window < t <= as_of`.
pub fn summarize(data_type: &'static str, recs: &[Record], as_of: i64) -> Item {
    let lower = as_of - WINDOW_MS;
    let inside: Vec<Record> = recs
        .iter()
        .filter(|r| r.t > lower && r.t <= as_of)
        .cloned()
        .collect();
    Item {
        data_type,
        count: i64::try_from(inside.len()).unwrap_or(i64::MAX),
        checksum: checksum(&inside),
        latest_change_at: inside.iter().map(|r| r.t).max(),
        error_code: "",
    }
}

/// ISO-8601 UTC with exactly three fraction digits.
pub fn format_time(ms: i64) -> String {
    match OffsetDateTime::from_unix_millis(ms) {
        Ok(t) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.year(),
            t.month().number(),
            t.day(),
            t.hour(),
            t.minute(),
            t.second(),
            t.nanosecond() / 1_000_000
        ),
        Err(_) => String::new(),
    }
}

/// The report body for the cut-off `as_of`: side `onprem`, module `checkin`.
pub fn report_json(tenant_id: &str, as_of: i64, items: &[Item]) -> String {
    let mut out = String::from("{\"tenant_id\":");
    stj::escape_into(&mut out, tenant_id);
    out.push_str(",\"module\":\"");
    out.push_str(MODULE);
    out.push_str("\",\"side\":\"onprem\",\"as_of\":\"");
    out.push_str(&format_time(as_of));
    out.push_str("\",\"error_code\":\"\",\"items\":[");
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"data_type\":\"");
        out.push_str(it.data_type);
        out.push_str("\",\"count\":");
        out.push_str(&it.count.to_string());
        out.push_str(",\"checksum\":\"");
        out.push_str(&it.checksum);
        out.push_str("\",\"latest_change_at\":");
        match it.latest_change_at {
            Some(ms) => {
                out.push('"');
                out.push_str(&format_time(ms));
                out.push('"');
            }
            None => out.push_str("null"),
        }
        out.push_str(",\"error_code\":\"");
        out.push_str(it.error_code);
        out.push_str("\"}");
    }
    out.push_str("]}");
    out
}

/// Where and as whom the report goes (`Agent:SyncParity`).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct HubConfig {
    /// `HubUrl`.
    pub hub_url: String,
    /// `ProjectId` (empty: [`DEFAULT_PROJECT`]).
    pub project_id: String,
    /// `Key`: the project's alert-hook key.
    pub key: String,
    /// `TenantId`: the tenant id the hub knows the hotel by. Empty: the enrolled tenant GUID in
    /// "N" form (32 lower-case hex), as the cloud reports it (`SyncParityCloud.cs:99`,
    /// `tenantId.ToString("N")`); set it to the registry's slug (e.g. awaken-da-nang) otherwise.
    pub tenant_id: String,
}

impl std::fmt::Debug for HubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubConfig")
            .field("hub_url", &self.hub_url)
            .field("project_id", &self.project_id)
            .field("key", &"<redacted>")
            .field("tenant_id", &self.tenant_id)
            .finish()
    }
}

impl HubConfig {
    /// Whether reporting is on: a hub URL, a key and a tenant slug are set.
    pub fn is_configured(&self) -> bool {
        [&self.hub_url, &self.key, &self.tenant_id]
            .iter()
            .all(|s| !s.trim().is_empty())
    }

    /// `<hub>/hooks/sync/<project>/<key>`.
    ///
    /// # Errors
    /// A description of a bad hub URL.
    pub fn hook_url(&self) -> Result<String, String> {
        let base = check_base_url(&self.hub_url).map_err(|e| e.to_string())?;
        let project = if self.project_id.trim().is_empty() {
            DEFAULT_PROJECT
        } else {
            self.project_id.trim()
        };
        let tail = format!(
            "hooks/sync/{}/{}",
            encode_path_segment(project),
            encode_path_segment(self.key.trim())
        );
        base.join(&tail)
            .map(|u| u.to_string())
            .map_err(|e| e.to_string())
    }
}

/// Posts one body; the HTTP status of the answer.
pub trait Poster: Send + Sync {
    /// # Errors
    /// A description of a transport failure.
    fn post(&self, url: &str, body: &str) -> Result<u16, String>;
}

/// The real poster.
pub struct HttpPoster {
    http: Client,
}

impl HttpPoster {
    /// A poster with the agent's proxy choice.
    pub fn new(user_agent: &str) -> HttpPoster {
        HttpPoster {
            http: Client::with_options(ClientOptions {
                timeout: Some(POST_TIMEOUT),
                proxy: proxy(),
                user_agent: Some(user_agent.to_string()),
                ..ClientOptions::default()
            }),
        }
    }
}

impl Poster for HttpPoster {
    fn post(&self, url: &str, body: &str) -> Result<u16, String> {
        let url = dl_http::Url::parse(url).map_err(|e| e.to_string())?;
        let request = Request::post(url, body.as_bytes().to_vec())
            .with_header("Content-Type", "application/json; charset=utf-8")
            .map_err(|e| e.to_string())?
            .with_timeout(POST_TIMEOUT);
        let response = self.http.request(&request).map_err(|e| e.to_string())?;
        Ok(response.status.as_u16())
    }
}

/// What one cycle did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The hub answered 2xx.
    Sent,
    /// Not configured.
    NotConfigured,
    /// Every try failed; the detail has no secrets.
    Failed(String),
}

/// One cycle: counts the ledger at the cut-off of `now_ms` and posts it (up to
/// [`MAX_ATTEMPTS`] tries, `pause` between them).
pub fn report_once(
    cfg: &HubConfig,
    poster: &dyn Poster,
    now_ms: i64,
    records: &dyn Fn(&str) -> Result<Vec<Record>, String>,
    pause: Duration,
    stop: &StopSignal,
) -> Outcome {
    if !cfg.is_configured() {
        return Outcome::NotConfigured;
    }
    let as_of = cut_off(now_ms);
    let items: Vec<Item> = DATA_TYPES
        .iter()
        .map(|dt| match records(dt) {
            Ok(recs) => summarize(dt, &recs, as_of),
            Err(_) => Item {
                error_code: ERR_LEDGER_READ_FAILED,
                ..summarize(dt, &[], as_of)
            },
        })
        .collect();
    let url = match cfg.hook_url() {
        Ok(u) => u,
        Err(e) => return Outcome::Failed(e),
    };
    let body = report_json(cfg.tenant_id.trim(), as_of, &items);
    let mut detail = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        match poster.post(&url, &body) {
            Ok(s) if (200..300).contains(&s) => return Outcome::Sent,
            Ok(s) => detail = format!("the hub answered HTTP {s}"),
            Err(e) => detail = e,
        }
        if attempt < MAX_ATTEMPTS && stop.wait_timeout(pause) {
            return Outcome::Failed("stopped while retrying".into());
        }
    }
    Outcome::Failed(detail)
}

/// The reporter loop: one report per 5 minutes until `stop`. Off (one info line) without a
/// hub URL, key and tenant slug.
pub fn run(
    cfg: &HubConfig,
    journal: &Arc<Journal>,
    poster: &dyn Poster,
    now_ms: &dyn Fn() -> i64,
    stop: &StopSignal,
) {
    if !cfg.is_configured() {
        dl_log::info!(
            "Sync parity reporting is off: no hub URL, key or tenant configured (Agent:SyncParity)."
        );
        return;
    }
    loop {
        let read = |dt: &str| Ok(journal.parity_records(dt));
        if let Outcome::Failed(detail) =
            report_once(cfg, poster, now_ms(), &read, RETRY_PAUSE, stop)
        {
            dl_log::warn!("Sync parity report not sent"; detail = %detail);
        }
        if stop.wait_timeout(Duration::from_millis(
            u64::try_from(TICK_MS).unwrap_or(300_000),
        )) {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
