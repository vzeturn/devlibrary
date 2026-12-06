//! `sql.restore_test` (RT-2207): proves a backup restores, on a scratch database, before the hub moves
//! a site (contract `docs/contracts/rt-verbs.json`).
//!
//! - Arguments `{backup_path, database, scratch_db?, drop_scratch?, tables?}`. `backup_path` is a local
//!   `.bak` file on a drive. `scratch_db` must start with `rt_restore_` (generated from the clock when
//!   absent); the verb refuses `smile` and `smilepms` (any case) as `database` or `scratch_db`, and any
//!   scratch name outside the prefix, before it sends one statement.
//! - Steps: the scratch name must be free (an existing database is never touched or dropped);
//!   `RESTORE FILELISTONLY`; `RESTORE DATABASE scratch WITH MOVE` to the instance's default data folder
//!   (file names derived from the scratch name, no `REPLACE`); row counts of `tables` (else every user
//!   table) on the scratch, and on `database` when it is reachable; then the scratch is dropped.
//! - The drop always runs once a restore was tried, on the error path too. `drop_scratch: false` keeps the
//!   scratch only after a good run. SQL error text is never returned, only a code.

use std::time::Instant;

use dl_json::{Value, json};

use crate::sql_backup::{BackupHost, SqlRun, database_ok, dir_ok, first_string, number, stamp};

/// The command kind.
pub const KIND: &str = "sql.restore_test";
/// The scratch prefix.
pub const PREFIX: &str = "rt_restore_";
/// Databases this verb never restores over, reads as scratch or names as its subject's scratch.
pub const PROTECTED: &[&str] = &["smile", "smilepms"];
/// Most tables compared in one call.
pub const MAX_TABLES: usize = 64;

/// The statements, one place so the tests can pin them.
pub mod sql {
    /// The database by name.
    pub const DATABASE: &str = "SELECT name, state_desc FROM sys.databases WHERE name = @db";
    /// The files in the backup.
    pub const FILELIST: &str = "RESTORE FILELISTONLY FROM DISK = @path";
    /// The instance's default data folder (SQL Server 2012 and later).
    pub const DATA_DIR: &str =
        "SELECT CAST(SERVERPROPERTY('InstanceDefaultDataPath') AS NVARCHAR(512)) AS dir";
    /// The same on older servers.
    pub const DATA_DIR_REGISTRY: &str = "EXEC master.dbo.xp_instance_regread N'HKEY_LOCAL_MACHINE', N'Software\\Microsoft\\MSSQLServer\\MSSQLServer', N'DefaultData'";

    /// `[name]` with `]` doubled.
    pub fn quote(n: &str) -> String {
        format!("[{}]", n.replace(']', "]]"))
    }
    /// The user tables of a database.
    pub fn tables(db: &str) -> String {
        format!(
            "SELECT s.name AS schema_name, t.name AS name FROM {d}.sys.tables t INNER JOIN {d}.sys.schemas s ON s.schema_id = t.schema_id ORDER BY s.name, t.name",
            d = quote(db)
        )
    }
    /// The row count of one table.
    pub fn count(db: &str, schema: &str, table: &str) -> String {
        format!(
            "SELECT COUNT_BIG(*) AS n FROM {}.{}.{}",
            quote(db),
            quote(schema),
            quote(table)
        )
    }
    /// The restore of the scratch; `moves` are `(logical name, target path)`.
    pub fn restore(scratch: &str, moves: &[(String, String)]) -> String {
        let mut s = format!(
            "RESTORE DATABASE {} FROM DISK = @path WITH RECOVERY",
            quote(scratch)
        );
        for (logical, to) in moves {
            s.push_str(&format!(
                ", MOVE N'{}' TO N'{}'",
                logical.replace('\'', "''"),
                to.replace('\'', "''")
            ));
        }
        s
    }
    /// The drop: nothing when the database is not there.
    pub fn drop(scratch: &str) -> String {
        let q = quote(scratch);
        format!(
            "IF DB_ID(@db) IS NOT NULL BEGIN ALTER DATABASE {q} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {q}; END"
        )
    }
}

/// One checked call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The backup file.
    pub backup_path: String,
    /// The source database (compared when reachable).
    pub database: String,
    /// The scratch database.
    pub scratch_db: String,
    /// Drop the scratch after a good run.
    pub drop_scratch: bool,
    /// Tables to compare; empty means every user table.
    pub tables: Vec<(String, String)>,
}

fn protected(n: &str) -> bool {
    PROTECTED.iter().any(|p| n.eq_ignore_ascii_case(p))
}

fn scratch_ok(n: &str) -> bool {
    database_ok(n)
        && n.len() > PREFIX.len()
        && n.is_char_boundary(PREFIX.len())
        && n[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
        && !protected(n)
}

/// `name` or `schema.name`, plain identifiers only.
fn table_ok(t: &str) -> Option<(String, String)> {
    let (s, n) = t.split_once('.').unwrap_or(("dbo", t));
    (database_ok(s) && database_ok(n)).then(|| (s.to_string(), n.to_string()))
}

/// Checks the arguments; the error never repeats a value.
///
/// # Errors
/// `(code, text)`: `REFUSED` for a protected or out-of-prefix name, else `BAD_ARGUMENTS`.
pub fn parse(args: &Value, now: u64) -> Result<Request, (&'static str, String)> {
    let bad = |m: &str| ("BAD_ARGUMENTS", format!("{KIND}: {m}"));
    let database = args.get("database").and_then(Value::as_str).unwrap_or("");
    if !database_ok(database) {
        return Err(bad("database must be 1-64 letters, digits or _"));
    }
    let path = args
        .get("backup_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !dir_ok(path) || !path.to_ascii_lowercase().ends_with(".bak") {
        return Err(bad(
            "backup_path must be a local .bak file such as D:\\Backups\\x.bak",
        ));
    }
    let scratch = match args.get("scratch_db") {
        None | Some(Value::Null) => format!("{PREFIX}{}", stamp(now)),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(bad("scratch_db must be text")),
    };
    if protected(database) || protected(&scratch) {
        return Err((
            "REFUSED",
            format!("{KIND}: a production database is never restored over or compared as scratch"),
        ));
    }
    if !scratch_ok(&scratch) {
        return Err((
            "REFUSED",
            format!("{KIND}: scratch_db must start with {PREFIX}"),
        ));
    }
    let drop_scratch = match args.get("drop_scratch") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad("drop_scratch must be true or false")),
    };
    let tables = match args.get("tables") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(t)) => {
            let mut out = Vec::new();
            for part in t.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                out.push(
                    table_ok(part)
                        .ok_or_else(|| bad("tables must be plain names, comma separated"))?,
                );
            }
            if out.len() > MAX_TABLES {
                return Err(bad("too many tables"));
            }
            out
        }
        Some(_) => return Err(bad("tables must be comma separated text")),
    };
    Ok(Request {
        backup_path: path.to_string(),
        database: database.to_string(),
        scratch_db: scratch,
        drop_scratch,
        tables,
    })
}

fn failed(code: &str, extra: Value) -> Value {
    let mut v = json!({"verb": KIND, "state": "failed", "code": code, "exit_code": 1, "scratch_dropped": false});
    if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
        for (k, val) in e.iter() {
            m.insert(k, val.clone());
        }
    }
    v
}

/// The answer when the site has no SQL login the agent can use.
pub fn handle_no_sql() -> (bool, String) {
    (false, failed("SQL_UNREACHABLE", Value::Null).to_string())
}

/// Runs the verb; returns `(ok, answer)`.
pub fn handle(args: &Value, db: &mut dyn SqlRun, host: &dyn BackupHost) -> (bool, String) {
    let req = match parse(args, host.unix_seconds()) {
        Ok(r) => r,
        Err((code, why)) => {
            let mut v = failed(code, Value::Null);
            if let Value::Object(m) = &mut v {
                m.insert("error", why);
            }
            return (false, v.to_string());
        }
    };
    let started = Instant::now();
    let (ok, mut v) = run(&req, db);
    if let Value::Object(m) = &mut v {
        m.insert(
            "duration_ms",
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        );
    }
    dl_log::info!("sql.restore_test finished"; scratch = req.scratch_db.as_str(), ok = ok);
    (ok, v.to_string())
}

fn exists(db: &mut dyn SqlRun, name: &str) -> Result<bool, ()> {
    let rows = db.query(sql::DATABASE, &[("@db", name)]).map_err(|_| ())?;
    Ok(first_string(&rows, "state_desc").is_some())
}

fn data_dir(db: &mut dyn SqlRun) -> Option<String> {
    if let Ok(rows) = db.query(sql::DATA_DIR, &[])
        && let Some(d) = first_string(&rows, "dir")
    {
        return Some(d);
    }
    let rows = db.query(sql::DATA_DIR_REGISTRY, &[]).ok()?;
    first_string(&rows, "Data").or_else(|| first_string(&rows, "data"))
}

fn moves(files: &[Value], dir: &str, scratch: &str) -> Vec<(String, String)> {
    let dir = dir.trim_end_matches(['\\', '/']);
    let mut data = 0;
    files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let logical = f.get("LogicalName").and_then(Value::as_str)?.to_string();
            let ty = f.get("Type").and_then(Value::as_str).unwrap_or("D");
            let ext = if ty.eq_ignore_ascii_case("L") {
                "ldf"
            } else if data == 0 {
                data += 1;
                "mdf"
            } else {
                "ndf"
            };
            Some((logical, format!("{dir}\\{scratch}_{i}.{ext}")))
        })
        .collect()
}

fn count(db: &mut dyn SqlRun, d: &str, schema: &str, table: &str) -> Result<u64, ()> {
    let rows = db
        .query(&sql::count(d, schema, table), &[])
        .map_err(|_| ())?;
    number(rows.first().and_then(|r| r.get("n"))).ok_or(())
}

/// Counts on the scratch and, when the source answers, on the source.
fn compare(req: &Request, db: &mut dyn SqlRun, source: bool) -> Result<Vec<Value>, &'static str> {
    let list: Vec<(String, String)> = if req.tables.is_empty() {
        db.query(&sql::tables(&req.scratch_db), &[])
            .map_err(|_| "COUNT_FAILED")?
            .iter()
            .filter_map(|r| {
                Some((
                    r.get("schema_name")?.as_str()?.to_string(),
                    r.get("name")?.as_str()?.to_string(),
                ))
            })
            .take(MAX_TABLES)
            .collect()
    } else {
        req.tables.clone()
    };
    let mut out = Vec::new();
    for (schema, table) in &list {
        let rows = count(db, &req.scratch_db, schema, table).map_err(|()| "COUNT_FAILED")?;
        let name = if schema == "dbo" {
            table.clone()
        } else {
            format!("{schema}.{table}")
        };
        let mut e = json!({"name": name, "rows": rows});
        if source
            && let Ok(src) = count(db, &req.database, schema, table)
            && let Value::Object(m) = &mut e
        {
            m.insert("source_rows", src);
            m.insert("match", src == rows);
        }
        out.push(e);
    }
    Ok(out)
}

/// The restore and the comparison; the scratch is dropped by the caller of this on every path.
fn restore_and_count(
    req: &Request,
    db: &mut dyn SqlRun,
    restored: &mut bool,
) -> Result<Vec<Value>, &'static str> {
    let p_path = [("@path", req.backup_path.as_str())];
    let files = db
        .query(sql::FILELIST, &p_path)
        .map_err(|_| "FILELIST_FAILED")?;
    let dir = data_dir(db).ok_or("NO_DATA_DIR")?;
    let mv = moves(&files, &dir, &req.scratch_db);
    if mv.is_empty() {
        return Err("FILELIST_FAILED");
    }
    *restored = true;
    db.run(&sql::restore(&req.scratch_db, &mv), &p_path)
        .map_err(|_| "RESTORE_FAILED")?;
    let source = matches!(exists(db, &req.database), Ok(true));
    compare(req, db, source)
}

fn run(req: &Request, db: &mut dyn SqlRun) -> (bool, Value) {
    match exists(db, &req.scratch_db) {
        Err(()) => return (false, failed("SQL_UNREACHABLE", Value::Null)),
        // Never touch, and never drop, a database that was already there.
        Ok(true) => return (false, failed("SCRATCH_EXISTS", Value::Null)),
        Ok(false) => {}
    }
    let mut tried = false;
    let result = restore_and_count(req, db, &mut tried);
    let keep = result.is_ok() && !req.drop_scratch;
    // The drop always runs once a restore may have started, success or not.
    let dropped = if keep {
        false
    } else {
        db.run(
            &sql::drop(&req.scratch_db),
            &[("@db", req.scratch_db.as_str())],
        )
        .is_ok()
    };
    match result {
        Ok(tables) => {
            let ok = keep || dropped;
            let all_match = tables
                .iter()
                .all(|t| t.get("match").is_none_or(|m| m.as_bool() == Some(true)));
            let v = json!({
                "verb": KIND,
                "state": if ok { "restored" } else { "restored_not_dropped" },
                "exit_code": i32::from(!ok),
                "database": req.database,
                "scratch_db": req.scratch_db,
                "scratch_dropped": dropped,
                "counts_match": all_match,
                "tables": tables,
            });
            (ok, v)
        }
        Err(code) => (
            false,
            failed(
                code,
                json!({"database": req.database, "scratch_db": req.scratch_db, "scratch_dropped": dropped}),
            ),
        ),
    }
}

#[cfg(test)]
#[path = "sql_restore_test_tests.rs"]
mod tests;
