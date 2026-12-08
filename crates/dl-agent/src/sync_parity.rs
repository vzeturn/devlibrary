//! Sync parity reports (RT-2351): what one side of an on-prem <-> cloud sync holds, as
//! a count and a canonical checksum per data type, posted to the Request Tracking hub
//! (`POST <hub>/hooks/sync/<project_id>/<key>`, request-tracking `docs/SYNC_PARITY.md`).
//!
//! Only primary keys and change times enter the checksum, and only the count, the checksum,
//! timestamps and short error codes leave the machine: never record content (G3).
//!
//! Generic over modules: a module lists its data types as [`TableSpec`]s (data type ->
//! table, key columns, change-time columns), reads them with [`read_records`] over its own
//! SQL connection and posts one [`Report`] per tick with [`post_report`].

use std::time::Duration;

use dl_hash::{Digest, Sha256};

use crate::hub::Transport;

/// The hub the reports go to when `DL_AGENT_SYNC_PARITY_HUB` is not set.
pub const DEFAULT_HUB: &str = "https://rt.hubvn.dev";
/// The report period and the cut-off grid: 5 minutes.
pub const PERIOD_MS: i64 = 300_000;
/// `off`, `0` or `false` switches the reports off even with a key.
pub const ENV_SWITCH: &str = "DL_AGENT_SYNC_PARITY";
/// The project's alert-hook key (secret: never logged).
pub const ENV_KEY: &str = "DL_AGENT_SYNC_PARITY_KEY";
/// The hub base URL (default [`DEFAULT_HUB`]).
pub const ENV_HUB: &str = "DL_AGENT_SYNC_PARITY_HUB";
/// The RT project id whose hook takes the reports (default: the module's).
pub const ENV_PROJECT: &str = "DL_AGENT_SYNC_PARITY_PROJECT";

/// One counted record: its primary key as text and its change time (UTC epoch ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The primary key as text (several key columns joined with `:`).
    pub key: String,
    /// The change time in UTC epoch milliseconds; a record without one counts at 0.
    pub change_ms: i64,
}

/// The report cut-off of `now_ms`: `floor(now / 5 min) * 5 min - 5 min`.
pub fn cutoff_ms(now_ms: i64) -> i64 {
    now_ms.div_euclid(PERIOD_MS) * PERIOD_MS - PERIOD_MS
}

/// The canonical checksum: records ordered by key (byte-wise string compare), one line
/// `<key>|<change ms>` each, joined with `\n`, SHA-256, lowercase hex.
pub fn canonical_checksum(records: &[Record]) -> String {
    let mut sorted: Vec<&Record> = records.iter().collect();
    sorted.sort_by(|a, b| a.key.cmp(&b.key).then(a.change_ms.cmp(&b.change_ms)));
    let mut h = Sha256::default();
    for (i, r) in sorted.iter().enumerate() {
        if i > 0 {
            h.update(b"\n");
        }
        h.update(r.key.as_bytes());
        h.update(b"|");
        h.update(r.change_ms.to_string().as_bytes());
    }
    dl_encoding::hex::encode(h.finalize())
}

/// The figures of one data type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// `orders`, `order_items`, ...
    pub data_type: String,
    /// Records with a change time at or before the cut-off.
    pub count: u64,
    /// [`canonical_checksum`] of those records.
    pub checksum: String,
    /// The newest change time among them (UTC epoch ms).
    pub latest_change_ms: Option<i64>,
    /// A short code when the data type could not be read; empty otherwise.
    pub error_code: String,
}

impl Item {
    /// The figures of `records` up to `as_of_ms` (later changes are left for the next tick).
    pub fn of(data_type: &str, records: &[Record], as_of_ms: i64) -> Item {
        let counted: Vec<Record> = records
            .iter()
            .filter(|r| r.change_ms <= as_of_ms)
            .cloned()
            .collect();
        Item {
            data_type: data_type.to_owned(),
            count: counted.len() as u64,
            checksum: canonical_checksum(&counted),
            latest_change_ms: counted.iter().map(|r| r.change_ms).max(),
            error_code: String::new(),
        }
    }

    /// A data type that could not be read: no figures, the error code.
    pub fn failed(data_type: &str, code: &str) -> Item {
        Item {
            data_type: data_type.to_owned(),
            count: 0,
            checksum: canonical_checksum(&[]),
            latest_change_ms: None,
            error_code: code.to_owned(),
        }
    }
}

/// One report body: one module of one tenant at one cut-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The tenant id as linked in the hub's customer registry.
    pub tenant_id: String,
    /// `pda-sync`, `einvoice`, `checkin`, `pms-site` or `membership`.
    pub module: String,
    /// `onprem` (this agent) or `cloud`.
    pub side: String,
    /// The cut-off the figures cover (UTC epoch ms).
    pub as_of_ms: i64,
    /// A code for the whole report (e.g. the database could not be reached); empty if none.
    pub error_code: String,
    /// One per data type.
    pub items: Vec<Item>,
}

impl Report {
    /// The JSON body of the contract.
    pub fn to_json(&self) -> String {
        let items: Vec<dl_json::Value> = self
            .items
            .iter()
            .map(|i| {
                dl_json::json!({
                    "data_type": i.data_type.as_str(),
                    "count": i.count,
                    "checksum": i.checksum.as_str(),
                    "latest_change_at": match i.latest_change_ms {
                        Some(ms) => dl_json::Value::from(iso_utc(ms)),
                        None => dl_json::Value::Null,
                    },
                    "error_code": i.error_code.as_str(),
                })
            })
            .collect();
        dl_json::to_string(&dl_json::json!({
            "tenant_id": self.tenant_id.as_str(),
            "module": self.module.as_str(),
            "side": self.side.as_str(),
            "as_of": iso_utc(self.as_of_ms),
            "error_code": self.error_code.as_str(),
            "items": items,
        }))
    }
}

/// `2026-12-08T10:00:00Z` (with `.mmm` when the milliseconds are not 0).
pub fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (sod / 3600, (sod / 60) % 60, sod % 60);
    if milli == 0 {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{milli:03}Z")
    }
}

// Howard Hinnant's civil_from_days / days_from_civil (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Days since 1970-01-01 of a civil date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A site-local wall time as read from the database (no zone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    /// Year.
    pub year: i32,
    /// Month 1-12.
    pub month: u32,
    /// Day 1-31.
    pub day: u32,
    /// Hour 0-23.
    pub hour: u32,
    /// Minute 0-59.
    pub minute: u32,
    /// Second 0-59.
    pub second: u32,
    /// Millisecond 0-999.
    pub milli: u32,
}

impl LocalTime {
    /// Parses SQL Server's style 126 text: `yyyy-mm-ddThh:mi:ss[.mmm]`.
    pub fn parse(s: &str) -> Option<LocalTime> {
        let b = s.as_bytes();
        if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' {
            return None;
        }
        let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<u32>().ok();
        let milli = match s.get(19..) {
            None | Some("") => 0,
            Some(f) => {
                let digits = f.strip_prefix('.')?;
                if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let padded = format!("{digits:0<3}");
                padded.get(..3)?.parse().ok()?
            }
        };
        let t = LocalTime {
            year: i32::try_from(num(0..4)?).ok()?,
            month: num(5..7)?,
            day: num(8..10)?,
            hour: num(11..13)?,
            minute: num(14..16)?,
            second: num(17..19)?,
            milli,
        };
        let valid = (1..=12).contains(&t.month)
            && (1..=31).contains(&t.day)
            && t.hour < 24
            && t.minute < 60
            && t.second < 60;
        valid.then_some(t)
    }

    /// Epoch milliseconds of this wall time read as UTC (callers subtract the site offset).
    pub fn as_if_utc_ms(&self) -> i64 {
        let days = days_from_civil(
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        );
        ((days * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second))
            * 1000)
            + i64::from(self.milli)
    }
}

/// One data type of a module: the table it is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableSpec {
    /// The contract's data type (`orders`).
    pub data_type: &'static str,
    /// The table in schema `dbo`.
    pub table: &'static str,
    /// The primary key columns (joined with `:` when more than one).
    pub key_columns: &'static [&'static str],
    /// Change-time columns, first non-NULL wins; the ones the table lacks are skipped.
    pub time_columns: &'static [&'static str],
}

fn ident(name: &str) -> Option<String> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    ok.then(|| format!("[{name}]"))
}

impl TableSpec {
    /// The query listing the table's columns (no row is read).
    pub fn columns_sql(&self) -> Option<String> {
        ident(self.table)?;
        Some(format!(
            "SELECT c.name FROM sys.columns AS c WHERE c.object_id = OBJECT_ID(N'dbo.{}')",
            self.table
        ))
    }

    /// The query of key and change time (site-local, style 126) of every record, with the
    /// change-time columns the table has (`present`, compared case-insensitively).
    pub fn records_sql(&self, present: &[String]) -> Option<String> {
        let table = ident(self.table)?;
        let has = |c: &str| present.iter().any(|p| p.eq_ignore_ascii_case(c));
        let mut keys = Vec::new();
        for k in self.key_columns {
            keys.push(format!("CONVERT(nvarchar(200), {})", ident(k)?));
        }
        if keys.is_empty() {
            return None;
        }
        let times: Vec<String> = self
            .time_columns
            .iter()
            .filter(|c| has(c))
            .map(|c| ident(c))
            .collect::<Option<_>>()?;
        let key = keys.join(" + N':' + ");
        let time = match times.len() {
            0 => "CAST(NULL AS varchar(23))".to_owned(),
            1 => format!("CONVERT(varchar(23), {}, 126)", times[0]),
            _ => format!("CONVERT(varchar(23), COALESCE({}), 126)", times.join(", ")),
        };
        Some(format!("SELECT {key} AS k, {time} AS t FROM dbo.{table}"))
    }

    /// Whether every key column is in `present`.
    pub fn keys_present(&self, present: &[String]) -> bool {
        self.key_columns
            .iter()
            .all(|k| present.iter().any(|p| p.eq_ignore_ascii_case(k)))
    }
}

/// Rows of key and change time, both as optional text.
pub type KeyTimeRows = Vec<(Option<String>, Option<String>)>;

/// Runs the read-only queries of [`read_records`]; errors are short codes.
pub trait ParityQuery {
    /// The first column of every row, as text.
    fn names(&mut self, sql: &str) -> Result<Vec<String>, String>;
    /// The first two columns of every row, as optional text.
    fn pairs(&mut self, sql: &str) -> Result<KeyTimeRows, String>;
}

/// Reads the key and change time of every record of `spec`; `to_utc_ms` turns a site-local
/// time into UTC epoch ms. A record without a change time counts at 0; one without a key
/// is skipped. Errors are short codes: `TABLE_MISSING`, `KEY_COLUMN_MISSING`,
/// `BAD_SPEC`, `BAD_TIME` or the query's code.
pub fn read_records(
    q: &mut dyn ParityQuery,
    spec: &TableSpec,
    to_utc_ms: &dyn Fn(&LocalTime) -> Option<i64>,
) -> Result<Vec<Record>, String> {
    let cols = q.names(&spec.columns_sql().ok_or("BAD_SPEC")?)?;
    if cols.is_empty() {
        return Err("TABLE_MISSING".into());
    }
    if !spec.keys_present(&cols) {
        return Err("KEY_COLUMN_MISSING".into());
    }
    let sql = spec.records_sql(&cols).ok_or("BAD_SPEC")?;
    let mut out = Vec::new();
    for (key, time) in q.pairs(&sql)? {
        let Some(key) = key else { continue };
        let change_ms = match time {
            None => 0,
            Some(t) => LocalTime::parse(&t)
                .and_then(|l| to_utc_ms(&l))
                .ok_or("BAD_TIME")?,
        };
        out.push(Record { key, change_ms });
    }
    Ok(out)
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn tds_code(e: &dl_tds::Error) -> String {
    match e.number() {
        Some(n) => format!("SQL_{n}"),
        None => "SQL_ERROR".into(),
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl ParityQuery for dl_tds::Client {
    fn names(&mut self, sql: &str) -> Result<Vec<String>, String> {
        let r = self.query(sql, &[]).map_err(|e| tds_code(&e))?;
        Ok(r.rows()
            .iter()
            .filter_map(|row| row.try_get::<String>(0))
            .collect())
    }

    fn pairs(&mut self, sql: &str) -> Result<KeyTimeRows, String> {
        let r = self.query(sql, &[]).map_err(|e| tds_code(&e))?;
        Ok(r.rows()
            .iter()
            .map(|row| (row.try_get::<String>(0), row.try_get::<String>(1)))
            .collect())
    }
}

/// Where the reports go: hub, project and the project's alert-hook key. `Debug` never
/// shows the key.
#[derive(Clone, PartialEq, Eq)]
pub struct HookConfig {
    /// The hub base URL.
    pub hub: String,
    /// The RT project id.
    pub project: String,
    key: String,
}

impl std::fmt::Debug for HookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookConfig")
            .field("hub", &self.hub)
            .field("project", &self.project)
            .finish_non_exhaustive()
    }
}

impl HookConfig {
    /// The reports' target from the environment (`get` reads a variable): on only when
    /// [`ENV_KEY`] holds a key and [`ENV_SWITCH`] is not `off`/`0`/`false`.
    pub fn from_env(
        get: &dyn Fn(&str) -> Option<String>,
        default_project: &str,
    ) -> Option<HookConfig> {
        let nonempty = |n: &str| {
            get(n)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        if let Some(s) = nonempty(ENV_SWITCH)
            && matches!(
                s.to_ascii_lowercase().as_str(),
                "off" | "0" | "false" | "no"
            )
        {
            return None;
        }
        let key = nonempty(ENV_KEY)?;
        let safe = |s: &str| {
            s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.~".contains(&c))
        };
        let project = nonempty(ENV_PROJECT).unwrap_or_else(|| default_project.to_owned());
        if !safe(&key) || !safe(&project) || project.is_empty() {
            return None;
        }
        let hub = nonempty(ENV_HUB).unwrap_or_else(|| DEFAULT_HUB.to_owned());
        Some(HookConfig {
            hub: hub.trim_end_matches('/').to_owned(),
            project,
            key,
        })
    }

    /// The hook URL (holds the key: never log it).
    fn url(&self) -> String {
        format!("{}/hooks/sync/{}/{}", self.hub, self.project, self.key)
    }
}

/// Why a report was not taken. Never holds the URL or the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostError {
    /// The hub answered with this status on the last attempt.
    Status(u16),
    /// The hub could not be reached on the last attempt.
    Unreachable,
    /// The wait between attempts was cut short (shutdown).
    Cancelled,
}

impl std::fmt::Display for PostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PostError::Status(c) => write!(f, "hub answered HTTP {c}"),
            PostError::Unreachable => f.write_str("hub unreachable"),
            PostError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for PostError {}

/// The wait before retry `attempt` (1-based): 2 s, 4 s, 8 s, ... capped at 60 s.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((2u64 << attempt.saturating_sub(1).min(5)).min(60))
}

/// Posts `report`, retrying a non-2xx answer or a transport failure up to `attempts`
/// times with [`backoff`]; `sleep` returns `false` when the host is stopping. 4xx other
/// than 408/429 is not retried (a wrong key or body stays wrong).
pub fn post_report(
    transport: &dyn Transport,
    hook: &HookConfig,
    report: &Report,
    attempts: u32,
    sleep: &dyn Fn(Duration) -> bool,
) -> Result<(), PostError> {
    let body = report.to_json();
    let headers = [("Content-Type", "application/json".to_owned())];
    let mut last = PostError::Unreachable;
    for attempt in 1..=attempts.max(1) {
        if attempt > 1 && !sleep(backoff(attempt - 1)) {
            return Err(PostError::Cancelled);
        }
        match transport.send("POST", &hook.url(), &headers, body.as_bytes()) {
            Ok((code, _)) if (200..300).contains(&code) => return Ok(()),
            Ok((code, _)) => {
                last = PostError::Status(code);
                if (400..500).contains(&code) && code != 408 && code != 429 {
                    return Err(last);
                }
            }
            Err(_) => last = PostError::Unreachable,
        }
    }
    Err(last)
}

#[cfg(test)]
#[path = "sync_parity_tests.rs"]
mod tests;
