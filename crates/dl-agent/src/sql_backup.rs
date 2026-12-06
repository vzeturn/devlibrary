//! `sql.backup` (RT-2172): a verified, copy-only backup of one database, taken before the hub moves
//! a site (contract `docs/contracts/rt-verbs.json`).
//!
//! - Arguments `{database, dir?}`. `database` is one plain name (letters, digits, `_`); it is
//!   passed to SQL Server as a parameter (`BACKUP DATABASE @db`), never pasted into the text. `dir`
//!   is a local folder on a drive (`D:\Backups`); without it the instance's default backup folder.
//! - Steps: the database must exist and be online; the free space of the drive must cover the
//!   database's data files plus a margin; then
//!   `BACKUP DATABASE @db TO DISK = @path WITH COPY_ONLY, CHECKSUM, NOINIT` and
//!   `RESTORE VERIFYONLY FROM DISK = @path WITH CHECKSUM`. COPY_ONLY leaves the backup chain of
//!   the site alone; the file name carries the UTC time, so it never collides with another file.
//! - It never deletes anything: no other backup, and not its own file when the verify fails (the
//!   answer then says `VERIFY_FAILED` and names the file).
//! - The connection is the agent's saved SQL login of `sql.json` (the same login the console
//!   `sql-setup` writes); a login without the right to back up answers `BACKUP_FAILED`.
//! - The answer carries the path, the size, the SHA-256 of the file (when the agent can read it),
//!   whether the backup holds page checksums, the free space seen and the duration. SQL error
//!   text is never returned, only a code.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use dl_hash::{Digest, Sha256};
use dl_json::{Value, json};

use crate::sql::pool::Connection;

/// The command kind.
pub const KIND: &str = "sql.backup";
/// Longest a backup or its verification may run.
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(4 * 3600);
/// Margin kept free beyond the data size: a tenth plus this many bytes.
pub const MARGIN_BYTES: u64 = 256 * 1024 * 1024;
/// Longest folder path taken.
pub const MAX_DIR: usize = 240;

/// What the verb needs from a SQL session.
pub trait SqlRun {
    /// A read-only statement; the rows of its first result set.
    ///
    /// # Errors
    /// The server's message.
    fn query(&mut self, sql: &str, params: &[(&str, &str)]) -> Result<Vec<Value>, String>;
    /// A statement without rows.
    ///
    /// # Errors
    /// The server's message.
    fn run(&mut self, sql: &str, params: &[(&str, &str)]) -> Result<(), String>;
}

impl<T: Connection> SqlRun for T {
    fn query(&mut self, sql: &str, params: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        self.query_json(sql, params).map_err(|e| e.to_string())
    }
    fn run(&mut self, sql: &str, params: &[(&str, &str)]) -> Result<(), String> {
        Connection::run(self, sql, params).map_err(|e| e.to_string())
    }
}

/// What the verb needs from the machine's file system and clock.
pub trait BackupHost {
    /// Seconds since 1970 (UTC).
    fn unix_seconds(&self) -> u64;
    /// The size of a file this agent can read.
    fn file_size(&self, path: &str) -> Option<u64>;
    /// The SHA-256 (hex) of a file this agent can read.
    fn sha256(&self, path: &str) -> Option<String>;
}

/// The statements, one place so the tests can pin them.
pub mod sql {
    /// The database by name: it must exist and say whether it is online.
    pub const DATABASE: &str = "SELECT name, state_desc FROM sys.databases WHERE name = @db";
    /// Bytes of the data files (an upper bound of the backup).
    pub const SIZE: &str = "SELECT CAST(SUM(CAST(size AS BIGINT)) * 8192 AS BIGINT) AS bytes FROM sys.master_files WHERE database_id = DB_ID(@db) AND type = 0";
    /// The instance's default backup folder (SQL Server 2012 and later).
    pub const DEFAULT_DIR: &str =
        "SELECT CAST(SERVERPROPERTY('InstanceDefaultBackupPath') AS NVARCHAR(512)) AS dir";
    /// The same on SQL Server 2008 R2 and older: the instance's registry value.
    pub const DEFAULT_DIR_REGISTRY: &str = "EXEC master.dbo.xp_instance_regread N'HKEY_LOCAL_MACHINE', N'Software\\Microsoft\\MSSQLServer\\MSSQLServer', N'BackupDirectory'";
    /// Free megabytes per fixed drive.
    pub const FREE_SPACE: &str = "EXEC master.dbo.xp_fixeddrives";
    /// The backup.
    pub const BACKUP: &str = "BACKUP DATABASE @db TO DISK = @path WITH COPY_ONLY, CHECKSUM, NOINIT";
    /// The verification.
    pub const VERIFY: &str = "RESTORE VERIFYONLY FROM DISK = @path WITH CHECKSUM";
    /// What the server recorded about the backup.
    pub const RECORD: &str = "SELECT TOP 1 s.backup_size AS bytes, s.has_backup_checksums AS has_checksum FROM msdb.dbo.backupset s INNER JOIN msdb.dbo.backupmediafamily m ON m.media_set_id = s.media_set_id WHERE m.physical_device_name = @path ORDER BY s.backup_finish_date DESC";
}

/// One checked call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The database.
    pub database: String,
    /// The folder, when given.
    pub dir: Option<String>,
}

/// A database name: 1 to 64 letters, digits or `_`.
pub fn database_ok(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A local folder on a drive: `X:\\...`, one line, no `..`, no quotes.
pub fn dir_ok(d: &str) -> bool {
    let b = d.as_bytes();
    d.len() <= MAX_DIR
        && b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
        && !d
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '|' | '*' | '?'))
        && !d.split(['\\', '/']).any(|s| s == "..")
}

/// Checks the arguments; the error never repeats a value.
///
/// # Errors
/// What is wrong, as text.
pub fn parse(args: &Value) -> Result<Request, String> {
    let database = args.get("database").and_then(Value::as_str).unwrap_or("");
    if !database_ok(database) {
        return Err(format!(
            "{KIND}: database must be 1-64 letters, digits or _"
        ));
    }
    let dir = match args.get("dir") {
        None | Some(Value::Null) => None,
        Some(Value::String(d)) if dir_ok(d) => Some(d.clone()),
        Some(_) => {
            return Err(format!(
                "{KIND}: dir must be a local folder such as D:\\Backups"
            ));
        }
    };
    Ok(Request {
        database: database.to_string(),
        dir,
    })
}

/// `yyyyMMdd_HHmmss` of Unix seconds (UTC).
pub fn stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}_{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn fail(code: &str, extra: Value) -> (bool, Value) {
    let mut v = json!({"verb": KIND, "state": "failed", "code": code});
    if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
        for (k, val) in e.iter() {
            m.insert(k, val.clone());
        }
    }
    (false, v)
}

pub(crate) fn first_string(rows: &[Value], key: &str) -> Option<String> {
    rows.first()
        .and_then(|r| r.get(key))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn number(v: Option<&Value>) -> Option<u64> {
    let v = v?;
    v.as_u64()
        .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn default_dir(db: &mut dyn SqlRun) -> Option<String> {
    if let Ok(rows) = db.query(sql::DEFAULT_DIR, &[])
        && let Some(d) = first_string(&rows, "dir")
    {
        return Some(d);
    }
    let rows = db.query(sql::DEFAULT_DIR_REGISTRY, &[]).ok()?;
    first_string(&rows, "Data").or_else(|| first_string(&rows, "data"))
}

fn free_mb(db: &mut dyn SqlRun, drive: char) -> Option<u64> {
    let rows = db.query(sql::FREE_SPACE, &[]).ok()?;
    rows.iter().find_map(|r| {
        let d = r.get("drive").and_then(Value::as_str)?;
        d.trim()
            .chars()
            .next()?
            .eq_ignore_ascii_case(&drive)
            .then_some(())?;
        number(r.get("MB free").or_else(|| r.get("MBfree")))
    })
}

/// Joins a folder and a file name with the Windows separator.
fn join(dir: &str, file: &str) -> String {
    let dir = dir.trim_end_matches(['\\', '/']);
    format!("{dir}\\{file}")
}

/// The answer when the site has no SQL login the agent can use.
pub fn handle_no_sql() -> (bool, String) {
    let (ok, v) = fail("SQL_UNREACHABLE", Value::Null);
    (ok, v.to_string())
}

/// Runs the verb; returns `(ok, answer)`.
pub fn handle(args: &Value, db: &mut dyn SqlRun, host: &dyn BackupHost) -> (bool, String) {
    let req = match parse(args) {
        Ok(r) => r,
        Err(why) => {
            let (_, mut v) = fail("BAD_ARGUMENTS", Value::Null);
            if let Value::Object(m) = &mut v {
                m.insert("error", why);
            }
            return (false, v.to_string());
        }
    };
    let (ok, v) = run(&req, db, host);
    dl_log::info!("sql.backup finished"; database = req.database.as_str(), ok = ok);
    (ok, v.to_string())
}

fn run(req: &Request, db: &mut dyn SqlRun, host: &dyn BackupHost) -> (bool, Value) {
    let started = Instant::now();
    let p_db = [("@db", req.database.as_str())];
    let Ok(rows) = db.query(sql::DATABASE, &p_db) else {
        return fail("SQL_UNREACHABLE", Value::Null);
    };
    let Some(state) = first_string(&rows, "state_desc") else {
        return fail("DB_NOT_FOUND", Value::Null);
    };
    if !state.eq_ignore_ascii_case("ONLINE") {
        return fail("DB_NOT_ONLINE", json!({"db_state": state}));
    }
    // A size that cannot be read is never taken as zero: the space check would pass blind.
    let Some(size) = db
        .query(sql::SIZE, &p_db)
        .ok()
        .and_then(|r| number(r.first().and_then(|r| r.get("bytes"))))
        .filter(|n| *n > 0)
    else {
        return fail("SPACE_UNKNOWN", Value::Null);
    };
    let Some(dir) = req.dir.clone().or_else(|| default_dir(db)) else {
        return fail("NO_BACKUP_DIR", Value::Null);
    };
    if !dir_ok(&dir) {
        return fail("NO_BACKUP_DIR", Value::Null);
    }
    let drive = dir.chars().next().unwrap_or('C');
    let need = size + size / 10 + MARGIN_BYTES;
    let free = free_mb(db, drive).map(|mb| mb.saturating_mul(1024 * 1024));
    match free {
        Some(f) if f < need => {
            return fail("NO_SPACE", json!({"free_bytes": f, "needed_bytes": need}));
        }
        None => return fail("SPACE_UNKNOWN", json!({"needed_bytes": need})),
        Some(_) => {}
    }
    let path = join(
        &dir,
        &format!(
            "{}_{}_copyonly.bak",
            req.database,
            stamp(host.unix_seconds())
        ),
    );
    let p_both = [("@db", req.database.as_str()), ("@path", path.as_str())];
    if db.run(sql::BACKUP, &p_both).is_err() {
        return fail("BACKUP_FAILED", json!({"path": path}));
    }
    if db.run(sql::VERIFY, &[("@path", path.as_str())]).is_err() {
        return fail("VERIFY_FAILED", json!({"path": path}));
    }
    let record = db
        .query(sql::RECORD, &[("@path", path.as_str())])
        .unwrap_or_default();
    let size_bytes = host
        .file_size(&path)
        .or_else(|| number(record.first().and_then(|r| r.get("bytes"))));
    let has_checksum = record
        .first()
        .and_then(|r| r.get("has_checksum"))
        .map(|v| v.as_bool().unwrap_or_else(|| number(Some(v)) == Some(1)));
    let v = json!({
        "verb": KIND,
        "state": "verified",
        "database": req.database,
        "path": path,
        "size_bytes": size_bytes,
        "sha256": host.sha256(&path),
        "page_checksums": has_checksum.unwrap_or(true),
        "copy_only": true,
        "verified": true,
        "free_bytes_before": free,
        "duration_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    });
    (true, v)
}

/// The machine: the clock and the files this agent can read.
pub struct SystemHost;

impl BackupHost for SystemHost {
    fn unix_seconds(&self) -> u64 {
        crate::now()
    }
    fn file_size(&self, path: &str) -> Option<u64> {
        std::fs::metadata(Path::new(path)).ok().map(|m| m.len())
    }
    fn sha256(&self, path: &str) -> Option<String> {
        let mut f = std::fs::File::open(Path::new(path)).ok()?;
        let mut h = Sha256::default();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Some(dl_encoding::hex::encode(h.finalize()))
    }
}

#[cfg(test)]
#[path = "sql_backup_tests.rs"]
mod tests;
