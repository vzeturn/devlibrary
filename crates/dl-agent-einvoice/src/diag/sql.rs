//! The SQL side of the sender diagnostic. Every statement is a read-only SELECT with bound
//! parameters. The few that must name a table or column found in the catalogue pass the names
//! as parameters and quote them server-side with `QUOTENAME` inside `sp_executesql`, so no host
//! string is ever spliced into SQL text by the agent. Columns are CAST to text in the statement.

use dl_json::{Map, Value};

use super::{MAX_STRING, MAX_VALUE, PATTERNS, Report, Section, clean, clip, matches, redact};

/// Most config values reported.
pub const MAX_CONFIG_ITEMS: usize = 100;
/// Most matching tables read.
const MAX_TABLES: usize = 30;
/// Most text columns read per table.
const MAX_COLUMNS: usize = 20;
/// A table with more rows is data, not configuration.
const SMALL_TABLE_ROWS: i64 = 200;

/// Runs one read-only query and returns every row with each column as text ("" for NULL).
/// Abstracted so the sections test without a live SQL Server.
pub trait Querier {
    /// `args` are bound text parameters (name without `@`, value).
    ///
    /// # Errors
    /// The failure text (not yet redacted).
    fn query(&self, sql: &str, args: &[(&str, &str)]) -> Result<Vec<Vec<String>>, String>;
}

/// A cell of `row` ("" when the row is short).
fn cell(row: &[String], i: usize) -> &str {
    row.get(i).map_or("", String::as_str)
}

/// Makes `p` a literal for T-SQL LIKE and wraps it in `%…%`.
fn like_escape(p: &str) -> String {
    let mut out = String::from("%");
    for c in p.chars() {
        match c {
            '[' => out.push_str("[[]"),
            '%' => out.push_str("[%]"),
            '_' => out.push_str("[_]"),
            c => out.push(c),
        }
    }
    out.push('%');
    out
}

/// `(e1 LIKE @pN OR e2 LIKE @pN …)` over `patterns`, parameter names from `start`; the text
/// only ever holds the fixed expressions and generated parameter names.
fn like_any(exprs: &[&str], patterns: &[&str], start: usize) -> (String, Vec<(String, String)>) {
    let mut parts = Vec::new();
    let mut args = Vec::new();
    for (i, p) in patterns.iter().enumerate() {
        let name = format!("p{}", start + i);
        for e in exprs {
            parts.push(format!("{e} LIKE @{name}"));
        }
        args.push((name, like_escape(p)));
    }
    (format!("({})", parts.join(" OR ")), args)
}

fn borrow(args: &[(String, String)]) -> Vec<(&str, &str)> {
    args.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect()
}

/// What the login sees of the server.
fn server_info(q: &dyn Querier, source: &str) -> Value {
    let mut m = Map::new();
    m.insert("source", source);
    match q.query(
        "SELECT CAST(DB_NAME() AS nvarchar(128)), CAST(SERVERPROPERTY('MachineName') AS nvarchar(128)), \
         CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), \
         CAST(ISNULL(HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER STATE'), 0) AS nvarchar(8))",
        &[],
    ) {
        Err(e) => {
            m.insert("error", clean(&e, MAX_STRING));
        }
        Ok(rows) => {
            if let Some(r) = rows.first() {
                for (key, i) in [("database", 0), ("server_machine", 1), ("version", 2)] {
                    if !cell(r, i).is_empty() {
                        m.insert(key, cell(r, i));
                    }
                }
                m.insert(
                    "view_server_state",
                    if cell(r, 3) == "1" { "yes" } else { "no" },
                );
            }
        }
    }
    Value::Object(m)
}

fn job_outcome(v: &str) -> &str {
    match v {
        "0" => "failed",
        "1" => "succeeded",
        "2" => "retry",
        "3" => "canceled",
        "5" => "unknown",
        other => other,
    }
}

/// SQL Agent job steps whose job name or command carries a sender pattern. Missing msdb
/// permission is a section error.
fn sql_jobs(q: &dyn Querier, source: &str) -> Result<Vec<Value>, String> {
    let mut patterns: Vec<&str> = PATTERNS.to_vec();
    patterns.push("fast");
    let (cond, args) = like_any(&["j.name", "s.step_name", "s.command"], &patterns, 1);
    let rows = q
        .query(
            &format!(
                "SELECT TOP (200) CAST(j.name AS nvarchar(256)), CAST(j.enabled AS nvarchar(8)), \
                 CAST(s.step_name AS nvarchar(256)), CAST(s.subsystem AS nvarchar(64)), \
                 LEFT(CAST(s.command AS nvarchar(max)), 2000), CAST(s.last_run_outcome AS nvarchar(8)), \
                 CAST(s.last_run_date AS nvarchar(16)) \
                 FROM msdb.dbo.sysjobs j JOIN msdb.dbo.sysjobsteps s ON s.job_id = j.job_id \
                 WHERE {cond} ORDER BY j.name, s.step_id"
            ),
            &borrow(&args),
        )
        .map_err(|e| format!("sql agent jobs (msdb): {}", redact(&e)))?;
    Ok(rows
        .iter()
        .filter(|r| matches(&[cell(r, 0), cell(r, 2), cell(r, 4)])) // "fast" inside a word
        .map(|r| {
            let mut m = Map::new();
            m.insert("source", source);
            m.insert("job_name", clip(cell(r, 0), 256));
            m.insert("enabled", cell(r, 1));
            m.insert("step_name", clip(cell(r, 2), 256));
            m.insert("subsystem", cell(r, 3));
            m.insert("command", clean(cell(r, 4), MAX_STRING));
            for (k, v) in [
                ("last_run_outcome", job_outcome(cell(r, 5))),
                ("last_run_date", cell(r, 6)),
            ] {
                if !v.is_empty() {
                    m.insert(k, v);
                }
            }
            Value::Object(m)
        })
        .collect())
}

/// The user sessions connected to the agent's database, grouped by host, program and login.
/// Without VIEW SERVER STATE SQL Server shows only the agent's own session; the caller records
/// that.
fn sql_sessions(q: &dyn Querier, source: &str) -> Result<Vec<Value>, String> {
    let rows = match q.query(
        "SELECT TOP (100) CAST(ISNULL(host_name, '') AS nvarchar(256)), CAST(ISNULL(program_name, '') AS nvarchar(512)), \
         CAST(ISNULL(login_name, '') AS nvarchar(256)), CAST(COUNT(*) AS nvarchar(16)) \
         FROM sys.dm_exec_sessions WHERE is_user_process = 1 AND database_id = DB_ID() \
         GROUP BY host_name, program_name, login_name ORDER BY COUNT(*) DESC",
        &[],
    ) {
        Ok(rows) => rows,
        Err(first) => {
            // SQL Server 2008 has no database_id on dm_exec_sessions.
            q.query(
                "SELECT TOP (100) CAST(RTRIM(hostname) AS nvarchar(256)), CAST(RTRIM(program_name) AS nvarchar(512)), \
                 CAST(RTRIM(loginame) AS nvarchar(256)), CAST(COUNT(*) AS nvarchar(16)) \
                 FROM sys.sysprocesses WHERE spid > 50 AND dbid = DB_ID() \
                 GROUP BY hostname, program_name, loginame ORDER BY COUNT(*) DESC",
                &[],
            )
            .map_err(|second| {
                format!("sql sessions: {}; fallback: {}", redact(&first), redact(&second))
            })?
        }
    };
    Ok(rows
        .iter()
        .map(|r| {
            let mut m = Map::new();
            m.insert("source", source);
            m.insert("host", clip(cell(r, 0), 128));
            m.insert("program", clean(cell(r, 1), 256));
            m.insert("login", clip(cell(r, 2), 128));
            m.insert("count", cell(r, 3));
            Value::Object(m)
        })
        .collect())
}

/// The table or column names that hint at an e-invoice or web-service configuration.
const SCHEMA_PATTERNS: [&str; 8] = [
    "hddt",
    "einv",
    "invoice",
    "vnpt",
    "hoadon",
    "ws_",
    "webservice",
    "url",
];

/// Tables that hold bills or guests: their rows are never read, whatever their size.
const SKIP_TABLE: [&str; 9] = [
    "folio", "guest", "bill", "trn", "profile", "customer", "member", "payment", "deposit",
];

fn skip_table(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    SKIP_TABLE.iter().any(|s| low.contains(s)) || low.contains("reserv")
}

/// Column names that may hold a credential: never read or sent.
pub fn is_secret_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    ["pass", "pwd", "secret", "token", "key"]
        .iter()
        .any(|s| low.contains(s))
        || low.contains("mat_khau")
        || low.contains("matkhau")
}

/// The URL-looking parts of a config value, redacted: full URLs, or else a host naming
/// vnpt/invoice/hddt. The rest of the value is never reported.
pub fn urls(v: &str) -> Vec<String> {
    let mut found = find_urls(v);
    if found.is_empty() {
        found = find_hosts(v);
    }
    found.iter().map(|f| clean(f, MAX_VALUE)).collect()
}

fn url_char(c: char) -> bool {
    !(c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
}

/// `(https?|wss?|ftp)://…` up to a space or quote, at most 5.
fn find_urls(v: &str) -> Vec<String> {
    let low = v.to_ascii_lowercase();
    let mut out = Vec::new();
    for (at, _) in low.match_indices("://") {
        let before = &low[..at];
        let Some(scheme) = ["https", "http", "wss", "ws", "ftp"]
            .into_iter()
            .find(|s| before.ends_with(s))
        else {
            continue;
        };
        let start = at - scheme.len();
        if start > 0 && low.as_bytes()[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &v[at + 3..];
        let len = rest.find(|c: char| !url_char(c)).unwrap_or(rest.len());
        if len > 0 {
            out.push(v[start..at + 3 + len].to_owned());
        }
        if out.len() == 5 {
            break;
        }
    }
    out
}

/// A host name containing vnpt, invoice or hddt (`einvoice.vnpt.vn:8443/ws`), at most 5.
fn find_hosts(v: &str) -> Vec<String> {
    let host_char = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    let mut out = Vec::new();
    let mut rest = v;
    while let Some(start) = rest.find(host_char) {
        let run_len = rest[start..]
            .find(|c: char| !host_char(c))
            .unwrap_or(rest.len() - start);
        let run = &rest[start..start + run_len];
        let tail = &rest[start + run_len..];
        rest = tail;
        let low = run.to_ascii_lowercase();
        let Some(kw) = ["vnpt", "invoice", "hddt"]
            .iter()
            .filter_map(|k| low.find(k))
            .min()
        else {
            continue;
        };
        // The last dot followed by two or more letters ends the host name.
        let Some(end) = low
            .match_indices('.')
            .filter(|(p, _)| *p > kw)
            .filter_map(|(p, _)| {
                let letters = low[p + 1..]
                    .bytes()
                    .take_while(u8::is_ascii_lowercase)
                    .count();
                (letters >= 2).then_some(p + 1 + letters)
            })
            .next_back()
        else {
            continue;
        };
        let mut found = run[..end].to_owned();
        if end == run.len() {
            if let Some(port) = tail.strip_prefix(':') {
                let digits = port.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 {
                    found.push(':');
                    found.push_str(&port[..digits]);
                    let after = &port[digits..];
                    if after.starts_with('/') {
                        let n = after.find(|c: char| !url_char(c)).unwrap_or(after.len());
                        found.push_str(&after[..n]);
                    }
                }
            } else if tail.starts_with('/') {
                let n = tail.find(|c: char| !url_char(c)).unwrap_or(tail.len());
                found.push_str(&tail[..n]);
            }
        }
        out.push(found);
        if out.len() == 5 {
            break;
        }
    }
    out
}

struct Table {
    schema: String,
    name: String,
}

/// Searches the catalogue for e-invoice-looking tables and columns and, for small tables only,
/// reports the URL-looking values of their text columns. Columns named like a credential are
/// never read.
fn sql_config(q: &dyn Querier, source: &str) -> (Vec<Value>, Option<String>) {
    let (cond, args) = like_any(&["c.TABLE_NAME", "c.COLUMN_NAME"], &SCHEMA_PATTERNS, 1);
    let rows = match q.query(
        &format!(
            "SELECT TOP (500) CAST(c.TABLE_SCHEMA AS nvarchar(128)), CAST(c.TABLE_NAME AS nvarchar(128)), \
             CAST(c.COLUMN_NAME AS nvarchar(128)), CAST(c.DATA_TYPE AS nvarchar(64)) \
             FROM INFORMATION_SCHEMA.COLUMNS c \
             JOIN INFORMATION_SCHEMA.TABLES t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
             WHERE t.TABLE_TYPE = 'BASE TABLE' AND {cond} \
             ORDER BY c.TABLE_SCHEMA, c.TABLE_NAME, c.ORDINAL_POSITION"
        ),
        &borrow(&args),
    ) {
        Ok(rows) => rows,
        Err(e) => return (Vec::new(), Some(format!("schema search: {}", redact(&e)))),
    };
    let mut tables: Vec<Table> = Vec::new();
    for r in &rows {
        let (schema, name) = (cell(r, 0), cell(r, 1));
        if skip_table(name) || tables.iter().any(|t| t.schema == schema && t.name == name) {
            continue;
        }
        tables.push(Table {
            schema: schema.to_owned(),
            name: name.to_owned(),
        });
    }
    let mut errs = Vec::new();
    if tables.len() > MAX_TABLES {
        errs.push(format!(
            "{} matching tables, only the first {MAX_TABLES} read",
            tables.len()
        ));
        tables.truncate(MAX_TABLES);
    }
    let mut out: Vec<Value> = Vec::new();
    for t in &tables {
        if out.len() >= MAX_CONFIG_ITEMS {
            break;
        }
        match table_urls(q, t) {
            Ok(vals) => out.extend(vals.into_iter().map(|mut v| {
                if let Value::Object(m) = &mut v {
                    m.insert("source", source);
                }
                v
            })),
            Err(e) => errs.push(format!("{}.{}: {}", t.schema, t.name, redact(&e))),
        }
    }
    out.truncate(MAX_CONFIG_ITEMS);
    let err = (!errs.is_empty()).then(|| clip(&errs.join("; "), 1000));
    (out, err)
}

/// The URL-looking values of one small table's text columns. The table and column names are
/// parameters, quoted by QUOTENAME on the server.
fn table_urls(q: &dyn Querier, t: &Table) -> Result<Vec<Value>, String> {
    let st = [("s", t.schema.as_str()), ("t", t.name.as_str())];
    let n = q.query(
        "SELECT CAST(ISNULL(SUM(p.rows), 0) AS nvarchar(32)) FROM sys.partitions p \
         WHERE p.object_id = OBJECT_ID(QUOTENAME(@s) + N'.' + QUOTENAME(@t)) AND p.index_id IN (0, 1)",
        &st,
    )?;
    let count = match n.first() {
        Some(r) => cell(r, 0)
            .trim()
            .parse::<i64>()
            .map_err(|e| format!("row count {:?}: {e}", cell(r, 0)))?,
        None => 0,
    };
    if count > SMALL_TABLE_ROWS {
        return Ok(Vec::new()); // a data table, not a configuration table
    }
    let cols = q.query(
        "SELECT TOP (100) CAST(COLUMN_NAME AS nvarchar(128)) FROM INFORMATION_SCHEMA.COLUMNS \
         WHERE TABLE_SCHEMA = @s AND TABLE_NAME = @t \
         AND DATA_TYPE IN ('char', 'varchar', 'nchar', 'nvarchar', 'text', 'ntext') \
         ORDER BY ORDINAL_POSITION",
        &st,
    )?;
    let mut out = Vec::new();
    let mut read = 0;
    for c in &cols {
        let col = cell(c, 0);
        if is_secret_name(col) {
            continue;
        }
        if read >= MAX_COLUMNS {
            break;
        }
        read += 1;
        let vals = q
            .query(
                "DECLARE @q nvarchar(max); \
                 SET @q = N'SELECT TOP (200) CAST(' + QUOTENAME(@c) + N' AS nvarchar(4000)) FROM ' \
                 + QUOTENAME(@s) + N'.' + QUOTENAME(@t) + N' WHERE CAST(' + QUOTENAME(@c) + N' AS nvarchar(4000)) LIKE N''%://%'' \
                 OR CAST(' + QUOTENAME(@c) + N' AS nvarchar(4000)) LIKE N''%vnpt%'' \
                 OR CAST(' + QUOTENAME(@c) + N' AS nvarchar(4000)) LIKE N''%invoice%'' \
                 OR CAST(' + QUOTENAME(@c) + N' AS nvarchar(4000)) LIKE N''%hddt%'''; \
                 EXEC sp_executesql @q",
                &[("s", t.schema.as_str()), ("t", t.name.as_str()), ("c", col)],
            )
            .map_err(|e| format!("column {col}: {e}"))?;
        let mut seen: Vec<String> = Vec::new();
        for v in &vals {
            for u in urls(cell(v, 0)) {
                if seen.contains(&u) {
                    continue;
                }
                let mut m = Map::new();
                m.insert("table", format!("{}.{}", t.schema, t.name));
                m.insert("column", col);
                m.insert("value", u.as_str());
                out.push(Value::Object(m));
                seen.push(u);
            }
        }
    }
    Ok(out)
}

/// Runs the SQL sections against one source and appends to the report.
pub fn collect_source(r: &mut Report, q: &dyn Querier, source: &str) {
    let info = server_info(q, source);
    let view_state_missing = info.get("view_server_state").and_then(Value::as_str) == Some("no");
    r.sql_servers.push(info);
    add(&mut r.sql_jobs, source, sql_jobs(q, source));
    match sql_sessions(q, source) {
        Ok(items) => {
            r.sessions.items.extend(items);
            if view_state_missing {
                r.sessions.add_error(&format!(
                    "{source}: login lacks VIEW SERVER STATE; only its own session is visible"
                ));
            }
        }
        Err(e) => r.sessions.add_error(&format!("{source}: {e}")),
    }
    let (cfg, err) = sql_config(q, source);
    r.config.items.extend(cfg);
    if let Some(e) = err {
        r.config.add_error(&format!("{source}: {e}"));
    }
    r.sql_jobs.cap(100);
    r.sessions.cap(100);
    r.config.cap(MAX_CONFIG_ITEMS);
}

fn add(section: &mut Section, source: &str, result: Result<Vec<Value>, String>) {
    match result {
        Ok(items) => section.items.extend(items),
        Err(e) => section.add_error(&format!("{source}: {e}")),
    }
}
