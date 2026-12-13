//! Sync-parity figures (RT-3078, RT-2351; port of `internal/syncparity` and the agent's
//! parity ledger in the Go E-Invoice agent).
//!
//! The hub compares these on-prem figures with the invoices it stored. Only keys and change
//! times enter the checksum; a report carries counts, a hex checksum, timestamps and error
//! codes, never record content. An invoice is keyed by its `source_ref`, a line by
//! `source_ref/line_key` (or `source_ref/#<index>` without a key); the change time is the
//! bill's `header.inv_date`.

use dl_hash::{Digest, Sha256};
use dl_json::Value;
use dl_time::OffsetDateTime;

use crate::gojson::{self, Obj, array};

/// The report cadence and the cut-off granularity (5 minutes).
pub const TICK_MS: i64 = 5 * 60 * 1000;
/// How far back both sides count (72 hours).
pub const WINDOW_MS: i64 = 72 * 60 * 60 * 1000;
/// Ledger entries this far behind the window can no longer be counted.
pub const PRUNE_AFTER_MS: i64 = WINDOW_MS + 24 * 60 * 60 * 1000;
/// The data type of the invoice headers.
pub const DATA_TYPE_INVOICES: &str = "invoices";
/// The data type of the invoice lines.
pub const DATA_TYPE_INVOICE_LINES: &str = "invoice_lines";
/// The error code of figures the ledger could not produce.
pub const ERR_LEDGER_READ_FAILED: &str = "ledger_read_failed";

/// One counted record: its key and change time (UTC epoch milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The primary key.
    pub key: String,
    /// The change time.
    pub t: i64,
}

/// What one collected bill adds to the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    /// The invoice date, epoch milliseconds.
    pub t: i64,
    /// The line record keys.
    pub lines: Vec<String>,
}

/// `Checksum`: records ordered by key then time, one line `<key>|<ms>` each, joined with
/// `\n`, SHA-256, lowercase hex.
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

/// `CutOff`: the last complete 5-minute boundary before `now_ms`.
pub fn cut_off(now_ms: i64) -> i64 {
    now_ms - now_ms.rem_euclid(TICK_MS) - TICK_MS
}

/// `Lower`: the exclusive window start, `as_of - window` or `since` when later.
pub fn lower(as_of: i64, since: i64) -> i64 {
    (as_of - WINDOW_MS).max(since)
}

/// One data type's figures, as the hub contract names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// `invoices` or `invoice_lines`.
    pub data_type: &'static str,
    /// Records counted.
    pub count: i64,
    /// Hex SHA-256 over the counted keys and times.
    pub checksum: String,
    /// The newest counted change time, epoch milliseconds.
    pub latest_change_at: Option<i64>,
    /// Set when the figures could not be produced (omitted when empty).
    pub error_code: String,
}

/// `Summarize`: the figures of the records with `lower < t <= as_of`.
pub fn summarize(data_type: &'static str, recs: &[Record], lower: i64, as_of: i64) -> Item {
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
        error_code: String::new(),
    }
}

/// What the agent sends with its heartbeat for one cut-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figures {
    /// The cut-off, epoch milliseconds.
    pub as_of: i64,
    /// When the ledger started, epoch milliseconds (none: Go's zero time).
    pub since: Option<i64>,
    /// Set when the ledger could not be read (omitted when empty).
    pub error_code: String,
    /// The invoices item, then the invoice lines item.
    pub items: Vec<Item>,
}

impl Figures {
    /// `ParityFigures`: the figures of `ledger` (key, entry) for the cut-off `as_of`.
    pub fn compute<'a>(
        as_of: i64,
        since: i64,
        ledger: impl Iterator<Item = (&'a String, &'a LedgerEntry)>,
    ) -> Figures {
        let prune_before = as_of - PRUNE_AFTER_MS;
        let mut invs = Vec::new();
        let mut lines = Vec::new();
        for (key, e) in ledger {
            if e.t < prune_before {
                continue;
            }
            invs.push(Record {
                key: key.clone(),
                t: e.t,
            });
            lines.extend(e.lines.iter().map(|k| Record {
                key: k.clone(),
                t: e.t,
            }));
        }
        let lo = lower(as_of, since);
        Figures {
            as_of,
            since: Some(since),
            error_code: String::new(),
            items: vec![
                summarize(DATA_TYPE_INVOICES, &invs, lo, as_of),
                summarize(DATA_TYPE_INVOICE_LINES, &lines, lo, as_of),
            ],
        }
    }

    /// `parityErrorFigures`: both data types carry `code`, so the hub shows an error, not a
    /// mismatch.
    pub fn error(as_of: i64, code: &str) -> Figures {
        let empty = |dt: &'static str| {
            let mut it = summarize(dt, &[], as_of, as_of);
            it.error_code = code.to_owned();
            it
        };
        Figures {
            as_of,
            since: None,
            error_code: code.to_owned(),
            items: vec![empty(DATA_TYPE_INVOICES), empty(DATA_TYPE_INVOICE_LINES)],
        }
    }

    /// The `parity` JSON object of the heartbeat body.
    pub fn write_json(&self, out: &mut String) {
        Obj::new(out)
            .raw("as_of", |o| {
                o.push_str(&format!("\"{}\"", format_nano(self.as_of)))
            })
            .raw("since", |o| match self.since {
                Some(ms) => o.push_str(&format!("\"{}\"", format_nano(ms))),
                None => o.push_str("\"0001-01-01T00:00:00Z\""),
            })
            .str_omit("error_code", &self.error_code)
            .raw("items", |o| {
                array(o, Some(&self.items), |o, it| {
                    Obj::new(o)
                        .str("data_type", it.data_type)
                        .int("count", it.count)
                        .str("checksum", &it.checksum)
                        .raw("latest_change_at", |o| match it.latest_change_at {
                            Some(ms) => o.push_str(&format!("\"{}\"", format_time(ms))),
                            None => o.push_str("null"),
                        })
                        .str_omit("error_code", &it.error_code)
                        .end();
                })
            })
            .end();
    }
}

fn utc(ms: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_millis(ms).ok()
}

/// Go's `time.Time` JSON form (RFC 3339, trailing zero fraction trimmed) for a UTC instant.
fn format_nano(ms: i64) -> String {
    utc(ms).map(gojson::rfc3339_nano_offset).unwrap_or_default()
}

/// `FormatTime`: ISO-8601 UTC with exactly three fraction digits.
pub fn format_time(ms: i64) -> String {
    match utc(ms) {
        Some(t) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.year(),
            t.month().number(),
            t.day(),
            t.hour(),
            t.minute(),
            t.second(),
            t.nanosecond() / 1_000_000
        ),
        None => String::new(),
    }
}

/// `LineKey`: `source_ref/line_key`, or `source_ref/#<index>` for a line without a key.
pub fn line_key(source_ref: &str, line_key: &str, idx: usize) -> String {
    if line_key.is_empty() {
        format!("{source_ref}/#{idx}")
    } else {
        format!("{source_ref}/{line_key}")
    }
}

/// `PayloadRecords`: the ledger entry of one pushed item (`item_json` is the PushItem).
/// `None` when the bill has no usable invoice date: it is left out on both sides.
pub fn entry_of_item(source_ref: &str, item_json: &str) -> Option<LedgerEntry> {
    let item = dl_json::parse(item_json).ok()?;
    let payload = item.get("payload")?;
    let inv_date = payload.get("header")?.get("inv_date")?.as_str()?;
    if inv_date.is_empty() {
        return None;
    }
    let t = OffsetDateTime::parse_rfc3339(inv_date).ok()?.unix_millis();
    let lines = payload
        .get("lines")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .map(|(i, ln)| {
            let k = ln
                .get("merged")
                .and_then(|m| m.get("line_key"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            line_key(source_ref, k, i)
        })
        .collect();
    Some(LedgerEntry { t, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_checksum_is_sha256_of_nothing() {
        assert_eq!(
            checksum(&[]),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn checksum_orders_by_key_and_matches_the_go_form() {
        let a = Record {
            key: "FO:2".into(),
            t: 5,
        };
        let b = Record {
            key: "FO:1".into(),
            t: 7,
        };
        let want = dl_encoding::hex::encode(Sha256::digest(b"FO:1|7\nFO:2|5"));
        assert_eq!(checksum(&[a, b]), want);
    }

    #[test]
    fn cut_off_is_the_previous_complete_tick() {
        // 14:32:10.123 -> 14:25:00
        let now = 14 * 3_600_000 + 32 * 60_000 + 10_123;
        assert_eq!(cut_off(now), 14 * 3_600_000 + 25 * 60_000);
        assert_eq!(cut_off(TICK_MS * 4), TICK_MS * 3);
    }

    #[test]
    fn lower_is_the_later_of_window_and_since() {
        assert_eq!(lower(WINDOW_MS * 2, 10), WINDOW_MS);
        assert_eq!(lower(WINDOW_MS * 2, WINDOW_MS + 5), WINDOW_MS + 5);
    }

    #[test]
    fn item_entry_reads_date_and_line_keys() {
        let item = r#"{"source_ref":"FO:9","payload":{"header":{"inv_date":"2026-12-01T10:00:00+07:00"},"lines":[{"merged":{"line_key":"a"}},{"merged":{}}]}}"#;
        let e = entry_of_item("FO:9", item).unwrap();
        assert_eq!(e.t, 1_796_094_000_000);
        assert_eq!(e.lines, vec!["FO:9/a".to_owned(), "FO:9/#1".to_owned()]);
        assert!(
            entry_of_item(
                "FO:9",
                r#"{"payload":{"header":{"inv_date":""},"lines":[]}}"#
            )
            .is_none()
        );
        assert!(entry_of_item("FO:9", r#"{"payload":{"header":{},"lines":[]}}"#).is_none());
    }

    #[test]
    fn figures_json_matches_the_go_agent_shape() {
        let as_of = 1_765_000_200_000; // on a tick
        let since = as_of - 3_600_000;
        let mut ledger = std::collections::BTreeMap::new();
        ledger.insert(
            "FO:1".to_owned(),
            LedgerEntry {
                t: as_of - 1000,
                lines: vec!["FO:1/a".into(), "FO:1/#1".into()],
            },
        );
        // Before since: left out of both sides.
        ledger.insert(
            "FO:0".to_owned(),
            LedgerEntry {
                t: since - 5,
                lines: vec!["FO:0/a".into()],
            },
        );
        let f = Figures::compute(as_of, since, ledger.iter());
        let mut out = String::new();
        f.write_json(&mut out);
        let v = dl_json::parse(&out).unwrap();
        assert!(
            v.get("as_of")
                .and_then(Value::as_str)
                .unwrap()
                .ends_with('Z')
        );
        assert!(v.get("since").and_then(Value::as_str).is_some());
        assert!(v.get("error_code").is_none());
        let items = v.get("items").and_then(Value::as_array).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].get("data_type").and_then(Value::as_str),
            Some("invoices")
        );
        assert_eq!(items[0].get("count").and_then(Value::as_i64), Some(1));
        assert_eq!(
            items[1].get("data_type").and_then(Value::as_str),
            Some("invoice_lines")
        );
        assert_eq!(items[1].get("count").and_then(Value::as_i64), Some(2));
        assert_eq!(
            items[0]
                .get("latest_change_at")
                .and_then(Value::as_str)
                .unwrap(),
            format_time(as_of - 1000)
        );
        let want_ck = checksum(&[Record {
            key: "FO:1".into(),
            t: as_of - 1000,
        }]);
        assert_eq!(
            items[0].get("checksum").and_then(Value::as_str),
            Some(want_ck.as_str())
        );
    }

    #[test]
    fn error_figures_carry_the_code_on_both_items() {
        let f = Figures::error(TICK_MS, ERR_LEDGER_READ_FAILED);
        let mut out = String::new();
        f.write_json(&mut out);
        assert!(out.contains(r#""since":"0001-01-01T00:00:00Z""#), "{out}");
        assert!(out.contains(r#""error_code":"ledger_read_failed""#));
        assert_eq!(out.matches("ledger_read_failed").count(), 3);
        assert!(out.contains(r#""latest_change_at":null"#));
        assert!(out.contains(r#""count":0"#));
    }
}
