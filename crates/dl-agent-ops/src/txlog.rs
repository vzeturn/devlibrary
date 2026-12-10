//! The in-transaction idempotency log (RT-2055 E3).
//!
//! PDA keeps its exactly-once row (`Pda_SyncCommandLog`) in the customer database, inserted
//! in the same transaction as the business write: a crash between statements rolls both
//! back, and a crash after COMMIT leaves the row that answers the replay. The local file
//! journal of pms-site cannot do that (a crash between COMMIT and the journal write would
//! apply money twice), so an op that declares a [`TxnLog`] gets the three statements below
//! from the executor ([`crate::exec::tx`]) instead.
//!
//! The statement texts are built from validated identifiers only; values are binds.

use std::fmt;

/// The log table of one op family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxnLog {
    table: String,
    key_col: String,
    hash_col: String,
    result_col: Option<String>,
}

/// A name that cannot be used as a table or column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadName(pub String);

impl fmt::Display for BadName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a plain SQL identifier", self.0)
    }
}

impl std::error::Error for BadName {}

fn ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && !b[0].is_ascii_digit()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

fn quoted_table(s: &str) -> Result<String, BadName> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() > 2 || parts.iter().any(|p| !ident(p)) {
        return Err(BadName(s.to_owned()));
    }
    Ok(parts
        .iter()
        .map(|p| format!("[{p}]"))
        .collect::<Vec<_>>()
        .join("."))
}

fn quoted_col(s: &str) -> Result<String, BadName> {
    if ident(s) {
        Ok(format!("[{s}]"))
    } else {
        Err(BadName(s.to_owned()))
    }
}

/// The identity of one command: its unique key and a hash of its request, so the same
/// key with other content is a conflict and not a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxnKey<'a> {
    /// The command id (unique in the log).
    pub key: &'a str,
    /// Hash of the request content.
    pub request_hash: &'a str,
}

/// What the claim of a key found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The key is new; the business statements run.
    Fresh,
    /// The same command ran before; its stored result (if the op stores one).
    Replay(Option<String>),
    /// The key exists with a different request hash.
    Conflict,
}

impl TxnLog {
    /// A log in `table` (`name` or `schema.name`) with its key and request-hash columns.
    ///
    /// # Errors
    /// A name is not a plain identifier.
    pub fn new(table: &str, key_col: &str, hash_col: &str) -> Result<TxnLog, BadName> {
        quoted_table(table)?;
        quoted_col(key_col)?;
        quoted_col(hash_col)?;
        Ok(TxnLog {
            table: table.to_owned(),
            key_col: key_col.to_owned(),
            hash_col: hash_col.to_owned(),
            result_col: None,
        })
    }

    /// Also stores a result text in `col`, returned on a replay.
    ///
    /// # Errors
    /// The name is not a plain identifier.
    pub fn with_result(mut self, col: &str) -> Result<TxnLog, BadName> {
        quoted_col(col)?;
        self.result_col = Some(col.to_owned());
        Ok(self)
    }

    /// Whether a result text is stored.
    pub fn stores_result(&self) -> bool {
        self.result_col.is_some()
    }

    fn t(&self) -> String {
        quoted_table(&self.table).unwrap_or_default()
    }

    fn k(&self) -> String {
        quoted_col(&self.key_col).unwrap_or_default()
    }

    fn h(&self) -> String {
        quoted_col(&self.hash_col).unwrap_or_default()
    }

    /// Inserts the key unless it exists (locking the key range until the commit) and
    /// answers `Claimed` = 1 for a new key, 0 for a known one. Params: `key`, `hash`.
    pub fn claim_sql(&self) -> String {
        let (t, k, h) = (self.t(), self.k(), self.h());
        format!(
            "INSERT INTO {t} ({k}, {h}) SELECT @key, @hash WHERE NOT EXISTS \
             (SELECT 1 FROM {t} WITH (UPDLOCK, HOLDLOCK) WHERE {k} = @key); \
             SELECT @@ROWCOUNT AS Claimed;"
        )
    }

    /// Reads the stored hash (and result) of a known key. Param: `key`.
    pub fn lookup_sql(&self) -> String {
        let (t, k, h) = (self.t(), self.k(), self.h());
        let r = self
            .result_col
            .as_deref()
            .and_then(|c| quoted_col(c).ok())
            .unwrap_or_else(|| "CAST(NULL AS nvarchar(max))".to_owned());
        format!("SELECT {h} AS RequestHash, {r} AS Result FROM {t} WHERE {k} = @key;")
    }

    /// Stores the result of the first run. Params: `key`, `result`; `None` without a
    /// result column.
    pub fn store_sql(&self) -> Option<String> {
        let c = quoted_col(self.result_col.as_deref()?).ok()?;
        Some(format!(
            "UPDATE {} SET {c} = @result WHERE {} = @key;",
            self.t(),
            self.k()
        ))
    }

    /// Decides what the claim and lookup answers mean.
    pub fn decide(
        claimed: i64,
        stored_hash: Option<&str>,
        stored_result: Option<String>,
        request_hash: &str,
    ) -> Claim {
        if claimed > 0 {
            return Claim::Fresh;
        }
        match stored_hash {
            Some(h) if h == request_hash => Claim::Replay(stored_result),
            _ => Claim::Conflict,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_validated_and_bracketed() {
        let l = TxnLog::new("dbo.Pda_SyncCommandLog", "CommandId", "RequestHash").unwrap();
        assert!(l.claim_sql().contains("[dbo].[Pda_SyncCommandLog]"));
        for bad in ["a b", "a;b", "a.b.c", "", "1a", "a]--"] {
            assert!(TxnLog::new(bad, "k", "h").is_err(), "{bad}");
            assert!(TxnLog::new("t", bad, "h").is_err(), "{bad}");
        }
        assert!(
            TxnLog::new("t", "k", "h")
                .unwrap()
                .with_result("a b")
                .is_err()
        );
    }

    #[test]
    fn the_three_statements_are_exact() {
        let l = TxnLog::new("Pda_SyncCommandLog", "CommandId", "RequestHash")
            .unwrap()
            .with_result("ResultJson")
            .unwrap();
        assert_eq!(
            l.claim_sql(),
            "INSERT INTO [Pda_SyncCommandLog] ([CommandId], [RequestHash]) SELECT @key, @hash WHERE NOT EXISTS (SELECT 1 FROM [Pda_SyncCommandLog] WITH (UPDLOCK, HOLDLOCK) WHERE [CommandId] = @key); SELECT @@ROWCOUNT AS Claimed;"
        );
        assert_eq!(
            l.lookup_sql(),
            "SELECT [RequestHash] AS RequestHash, [ResultJson] AS Result FROM [Pda_SyncCommandLog] WHERE [CommandId] = @key;"
        );
        assert_eq!(
            l.store_sql().unwrap(),
            "UPDATE [Pda_SyncCommandLog] SET [ResultJson] = @result WHERE [CommandId] = @key;"
        );
        let plain = TxnLog::new("T", "K", "H").unwrap();
        assert!(plain.store_sql().is_none());
        assert!(
            plain
                .lookup_sql()
                .contains("CAST(NULL AS nvarchar(max)) AS Result")
        );
    }

    #[test]
    fn a_claim_is_fresh_a_replay_or_a_conflict() {
        assert_eq!(TxnLog::decide(1, None, None, "h"), Claim::Fresh);
        assert_eq!(
            TxnLog::decide(0, Some("h"), Some("r".into()), "h"),
            Claim::Replay(Some("r".into()))
        );
        assert_eq!(TxnLog::decide(0, Some("h"), None, "h"), Claim::Replay(None));
        assert_eq!(TxnLog::decide(0, Some("other"), None, "h"), Claim::Conflict);
        assert_eq!(TxnLog::decide(0, None, None, "h"), Claim::Conflict);
    }
}
