//! The transaction scope API for module code (RT-2055 E2) with the in-transaction
//! idempotency log (E3).
//!
//! `exec.tx(...)` opens one transaction on the connection of a database family, hands the
//! module a [`Tx`] that can run only the registered statements the op declares, and commits
//! (a write) or rolls back (a read, or any error). Branching logic (hash guards, schema
//! guards, TCVN3 decoding, applock order) stays in the module's closure; the registry holds
//! the statements. The executor adds no statement, retry or reordering of its own: a
//! deadlock surfaces to the caller, who decides (a retry would re-run its branching).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use dl_json::{Map, Value as J};
use dl_tds::{Param, ParamValue};

use super::bind::{bind_value, json_str};
use super::{ExecErr, Limits, SetBuilder, SqlExecutor};
use crate::ctx::Ctx;
use crate::db::{self, DbError};
use crate::ops;
use crate::stmt::{Stmt, StmtKind, StmtParam, StmtParamType, StmtRegistry, key_of};
use crate::txlog::{Claim, TxnKey, TxnLog};
use crate::wire::Row;

/// Whether the transaction may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxKind {
    /// Rolled back at the end.
    Read,
    /// Committed at the end.
    Write,
}

/// One named transaction shape: what an op declares.
#[derive(Debug, Clone)]
pub struct TxSpec<'a> {
    /// The op name (for logs and errors only).
    pub name: &'a str,
    /// The database family (the connection).
    pub family: &'a str,
    /// Read or write.
    pub kind: TxKind,
    /// The statement ids the closure may run (every variant of an id is allowed).
    pub allowed: &'a [&'a str],
    /// The time the whole transaction may take.
    pub timeout: Duration,
    /// `SET LOCK_TIMEOUT` in milliseconds.
    pub lock_timeout_ms: u32,
    /// `SET DEADLOCK_PRIORITY` (-10..=10), when the op sets one.
    pub deadlock_priority: Option<i8>,
    /// The exactly-once log of the op (E3); a write only.
    pub txn_log: Option<&'a TxnLog>,
}

impl<'a> TxSpec<'a> {
    /// A spec with the executor's defaults (10 s lock timeout, no log).
    pub fn new(name: &'a str, family: &'a str, kind: TxKind, allowed: &'a [&'a str]) -> TxSpec<'a> {
        TxSpec {
            name,
            family,
            kind,
            allowed,
            timeout: Duration::from_secs(30),
            lock_timeout_ms: 10_000,
            deadlock_priority: None,
            txn_log: None,
        }
    }
}

/// Why a transaction did not complete. Nothing a failure carries is ever argument data.
#[derive(Debug)]
pub enum TxError {
    /// The spec is inconsistent (a log on a read, a log without a key, an unknown id).
    Spec(String),
    /// The closure asked for a statement the spec does not allow, or of another family.
    NotAllowed(String),
    /// A statement id or variant is not registered.
    UnknownStmt(String),
    /// An argument does not fit the statement's typed parameters.
    BadArgs(String),
    /// No connection is configured for the family.
    NoConnection(String),
    /// The database or the driver.
    Db(DbError),
    /// COMMIT failed: the outcome is unknown.
    Commit,
    /// A result passed the row or byte cap.
    TooLarge,
    /// A value could not be encoded.
    Encode(String),
    /// The key exists with a different request hash.
    Conflict,
    /// The module's own business rule ended the transaction; rolled back.
    Abort(String),
}

impl TxError {
    /// The SQL Server error number, if the server raised one.
    pub fn sql_number(&self) -> Option<i32> {
        match self {
            TxError::Db(e) => e.number(),
            _ => None,
        }
    }
}

impl fmt::Display for TxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TxError::Spec(m) => write!(f, "tx spec: {m}"),
            TxError::NotAllowed(m) => write!(f, "statement not allowed: {m}"),
            TxError::UnknownStmt(m) => write!(f, "unknown statement: {m}"),
            TxError::BadArgs(m) => write!(f, "invalid_args: {m}"),
            TxError::NoConnection(m) => write!(f, "no connection configured for {m}"),
            TxError::Db(e) => write!(f, "database: {e}"),
            TxError::Commit => f.write_str("commit_outcome_unknown"),
            TxError::TooLarge => f.write_str("result_too_large"),
            TxError::Encode(m) => write!(f, "result_encoding: {m}"),
            TxError::Conflict => f.write_str("request_key_conflict"),
            TxError::Abort(m) => write!(f, "aborted: {m}"),
        }
    }
}

impl std::error::Error for TxError {}

impl From<DbError> for TxError {
    fn from(e: DbError) -> TxError {
        TxError::Db(e)
    }
}

impl From<ExecErr> for TxError {
    fn from(e: ExecErr) -> TxError {
        match e {
            ExecErr::Db(e) => TxError::Db(e),
            ExecErr::Commit => TxError::Commit,
            ExecErr::TooLarge => TxError::TooLarge,
            ExecErr::NotAllowed => TxError::NotAllowed("proc".into()),
            ExecErr::Encode(m) => TxError::Encode(m),
        }
    }
}

/// How a transaction ended.
#[derive(Debug, PartialEq)]
pub enum TxOutcome<T> {
    /// The closure ran and the transaction was committed (or rolled back, for a read).
    Done(T),
    /// The key was already logged with the same request: the closure did not run; the
    /// stored result, if the log keeps one.
    Replayed(Option<String>),
}

/// What one statement returned.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct StmtOut {
    /// The result sets (a set without columns is not listed).
    pub sets: Vec<Vec<Row>>,
    /// Rows per listed set.
    pub rowcounts: Vec<i64>,
}

/// The open transaction a module closure works in.
pub struct Tx<'a, 'c> {
    ctx: &'a Ctx,
    conn: &'a mut db::Conn<'c>,
    reg: &'a StmtRegistry,
    spec: &'a TxSpec<'a>,
    limits: Limits,
    names: BTreeMap<String, String>,
    trace: Vec<String>,
    log_result: Option<String>,
}

impl<'a> Tx<'a, '_> {
    /// Names the site database a dynamic placeholder stands for (validated when used).
    pub fn set_db_name(&mut self, placeholder: &str, name: &str) {
        self.names.insert(placeholder.to_owned(), name.to_owned());
    }

    /// Names the procedure a `{slot}` of a statement stands for (validated when used).
    pub fn set_proc_name(&mut self, slot: &str, name: &str) {
        self.names.insert(slot.to_owned(), name.to_owned());
    }

    /// The text and typed parameters a statement would send for `args`: what
    /// [`Tx::stmt`] binds, without running it (a recorded-wire diff compares these).
    ///
    /// # Errors
    /// As [`Tx::stmt`], except for the database.
    pub fn prepare(
        &self,
        id: &str,
        variant: Option<&str>,
        args: &Map,
    ) -> Result<(String, Vec<Param>), TxError> {
        let st = self.lookup(id, variant)?;
        let text = st
            .render(&self.names)
            .map_err(|e| TxError::BadArgs(e.message))?;
        Ok((text, bind_stmt(st, args)?))
    }

    /// As [`Tx::stmt`] (or [`Tx::stmt_variant`]) but hands back the driver's results
    /// untouched, for a module that keeps its own row decoding. No row or byte cap is applied.
    ///
    /// # Errors
    /// As [`Tx::stmt`].
    pub fn stmt_raw(
        &mut self,
        id: &str,
        variant: Option<&str>,
        args: &Map,
    ) -> Result<dl_tds::Results, TxError> {
        let (text, params) = self.prepare(id, variant, args)?;
        let r = self.conn.query(self.ctx, &text, &params)?;
        self.trace.push(key_of(id, variant));
        Ok(r)
    }

    /// Runs the registered statement `id` (or its variant) with the text and the typed
    /// parameters a module built (RT-2055 R3): the text must be the registered one (or the
    /// registered template with its holes filled by their kind) and the parameters must fit
    /// the declared ones, else nothing is sent. The driver's results come back untouched.
    ///
    /// # Errors
    /// Not allowed, unknown, text or parameters outside the registration, or the database.
    pub fn stmt_checked(
        &mut self,
        id: &str,
        variant: Option<&str>,
        text: &str,
        params: &[Param],
    ) -> Result<dl_tds::Results, TxError> {
        let st = self.lookup(id, variant)?;
        st.conforms(text, &self.names)
            .map_err(|e| TxError::BadArgs(e.message))?;
        st.check_params(params)
            .map_err(|e| TxError::BadArgs(e.message))?;
        let r = self.conn.query(self.ctx, text, params)?;
        self.trace.push(key_of(id, variant));
        Ok(r)
    }

    /// As [`Tx::stmt_checked`] for a registered stored procedure call: `procedure` must be
    /// the registered name.
    ///
    /// # Errors
    /// As [`Tx::stmt_checked`].
    pub fn call_checked(
        &mut self,
        id: &str,
        procedure: &str,
        params: &[Param],
    ) -> Result<dl_tds::Results, TxError> {
        let st = self.lookup(id, None)?;
        if st.kind != StmtKind::Proc {
            return Err(TxError::NotAllowed(format!("{id} is not a procedure call")));
        }
        st.conforms(procedure, &self.names)
            .map_err(|e| TxError::BadArgs(e.message))?;
        st.check_params(params)
            .map_err(|e| TxError::BadArgs(e.message))?;
        let r = self.conn.call(self.ctx, procedure, params)?;
        self.trace.push(id.to_owned());
        Ok(r)
    }

    /// `SET LOCK_TIMEOUT ms` inside the transaction (-1 waits): a module that bounds the row
    /// lock waits of one step. The number is the only thing in the text.
    ///
    /// # Errors
    /// `ms` outside -1..=600000, or the database.
    pub fn set_lock_timeout(&mut self, ms: i32) -> Result<(), TxError> {
        if !(-1..=600_000).contains(&ms) {
            return Err(TxError::BadArgs("lock timeout must be -1..=600000".into()));
        }
        self.conn
            .batch(self.ctx, &format!("SET LOCK_TIMEOUT {ms}"))?;
        Ok(())
    }

    fn lookup(&self, id: &str, variant: Option<&str>) -> Result<&'a Stmt, TxError> {
        if !self.spec.allowed.contains(&id) {
            return Err(TxError::NotAllowed(format!(
                "{id} is not part of {}",
                self.spec.name
            )));
        }
        let st = match variant {
            Some(v) => self.reg.variant(id, v),
            None => self.reg.get(id),
        }
        .ok_or_else(|| {
            TxError::UnknownStmt(variant.map_or(id.to_owned(), |v| format!("{id}#{v}")))
        })?;
        if st.family != self.spec.family {
            return Err(TxError::NotAllowed(format!(
                "{id} belongs to {}",
                st.family
            )));
        }
        Ok(st)
    }

    /// Runs the statement `id` (its only text).
    ///
    /// # Errors
    /// Not allowed, unknown, bad args, or the database refused it.
    pub fn stmt(&mut self, id: &str, args: &Map) -> Result<StmtOut, TxError> {
        self.run(id, None, args)
    }

    /// Runs the named variant of a schema-adaptive statement.
    ///
    /// # Errors
    /// As [`Tx::stmt`].
    pub fn stmt_variant(
        &mut self,
        id: &str,
        variant: &str,
        args: &Map,
    ) -> Result<StmtOut, TxError> {
        self.run(id, Some(variant), args)
    }

    /// The keys of the statements run so far, in order (`id` or `id#variant`): what a
    /// recorded-wire diff compares.
    pub fn trace(&self) -> &[String] {
        &self.trace
    }

    /// The server messages the session collected since the last call: a module that maps a
    /// failure keeps them (an error that is not the last message, such as a permission error
    /// before a batch's own error, is in this list only).
    pub fn take_messages(&mut self) -> Vec<dl_tds::Message> {
        self.conn.take_messages()
    }

    /// The result text the op's log keeps for a replay of this command.
    pub fn set_log_result(&mut self, text: &str) {
        self.log_result = Some(text.to_owned());
    }

    fn run(&mut self, id: &str, variant: Option<&str>, args: &Map) -> Result<StmtOut, TxError> {
        let st = self.lookup(id, variant)?;
        let text = st
            .render(&self.names)
            .map_err(|e| TxError::BadArgs(e.message))?;
        let params = bind_stmt(st, args)?;
        let r = self.conn.query(self.ctx, &text, &params)?;
        self.trace.push(st.key());
        let mut b = SetBuilder {
            max_rows: self.limits.max_rows_per_set,
            max_bytes: self.limits.max_result_bytes,
            bytes: 0,
            sets: Vec::new(),
            rowcounts: Vec::new(),
        };
        b.read_sets(&r)?;
        Ok(StmtOut {
            sets: b.sets,
            rowcounts: b.rowcounts,
        })
    }

    fn raw(&mut self, sql: &str, params: &[Param]) -> Result<StmtOut, TxError> {
        let r = self.conn.query(self.ctx, sql, params)?;
        let mut b = SetBuilder {
            max_rows: self.limits.max_rows_per_set,
            max_bytes: self.limits.max_result_bytes,
            bytes: 0,
            sets: Vec::new(),
            rowcounts: Vec::new(),
        };
        b.read_sets(&r)?;
        Ok(StmtOut {
            sets: b.sets,
            rowcounts: b.rowcounts,
        })
    }

    fn claim(&mut self, log: &TxnLog, key: &TxnKey<'_>) -> Result<Claim, TxError> {
        let p = [
            Param::new("key", key.key),
            Param::new("hash", key.request_hash),
        ];
        let out = self.raw(&log.claim_sql(), &p)?;
        let claimed = out
            .sets
            .first()
            .and_then(|s| s.first())
            .and_then(|r| r.get("Claimed"))
            .and_then(crate::json::as_int)
            .ok_or_else(|| TxError::Encode("the log claim answered no Claimed".into()))?;
        if claimed > 0 {
            return Ok(Claim::Fresh);
        }
        let out = self.raw(&log.lookup_sql(), &p[..1])?;
        let row = out.sets.first().and_then(|s| s.first());
        let hash = row.and_then(|r| r.get("RequestHash")).and_then(json_str);
        let result = row
            .and_then(|r| r.get("Result"))
            .and_then(json_str)
            .map(str::to_owned);
        Ok(TxnLog::decide(claimed, hash, result, key.request_hash))
    }
}

/// Binds a statement's args to its typed parameters. Values are only ever binds; an
/// argument that is not a parameter is refused, and an error names the argument, never its
/// value.
pub(crate) fn bind_stmt(st: &Stmt, args: &Map) -> Result<Vec<Param>, TxError> {
    let mut out = Vec::with_capacity(st.params.len());
    for p in &st.params {
        let raw = args.get(&p.name);
        if raw.is_none() && !p.nullable {
            return Err(TxError::BadArgs(format!("{}: required", p.name)));
        }
        let v = bind_value(&as_op_param(p), raw)
            .map_err(|e| TxError::BadArgs(format!("{}: {e}", p.name)))?;
        out.push(Param::new(&p.name, exact_width(p.typ, v)));
    }
    let mut extra: Vec<&String> = args
        .keys()
        .filter(|k| !st.params.iter().any(|p| p.name == **k))
        .collect();
    extra.sort();
    if let Some(k) = extra.first() {
        return Err(TxError::BadArgs(format!(
            "{k}: not an argument of {}",
            st.id
        )));
    }
    Ok(out)
}

/// Module SQL bound each integer at its own width (.NET `byte`/`short`/`int`, Rust `u8`/`i32`),
/// not as the `bigint` the manifest ops send (E5): the plan cache and the parameter
/// declaration of a statement stay what the module sent before the fold.
fn exact_width(typ: StmtParamType, v: ParamValue) -> ParamValue {
    match (typ, v) {
        (StmtParamType::TinyInt, ParamValue::I64(n)) => {
            ParamValue::U8(n.and_then(|x| u8::try_from(x).ok()))
        }
        (StmtParamType::SmallInt, ParamValue::I64(n)) => {
            ParamValue::I16(n.and_then(|x| i16::try_from(x).ok()))
        }
        (StmtParamType::Int, ParamValue::I64(n)) => {
            ParamValue::I32(n.and_then(|x| i32::try_from(x).ok()))
        }
        (_, v) => v,
    }
}

fn as_op_param(p: &StmtParam) -> ops::Param {
    ops::Param {
        name: p.name.clone(),
        typ: p.typ.name().to_owned(),
        arg: p.name.clone(),
        value: None,
        nullable: p.nullable,
        size: p
            .size
            .map(|n| J::Number(dl_json::Number::from(i64::from(n)))),
        output: false,
    }
}

fn rollback_quiet(conn: &mut db::Conn<'_>) {
    super::rollback(conn);
}

impl SqlExecutor {
    /// Runs `f` in one transaction as `spec` declares (E2); see the module docs.
    ///
    /// With a [`TxnLog`] (E3) the key is claimed first in the same transaction: a known key
    /// with the same request hash answers [`TxOutcome::Replayed`] without running `f`; one
    /// with another hash is [`TxError::Conflict`]. The log row and the business writes
    /// commit or roll back together.
    ///
    /// # Errors
    /// The spec is inconsistent, no connection exists, the closure failed, or the
    /// database refused something; the transaction is rolled back in every case but
    /// [`TxError::Commit`] (outcome unknown).
    pub fn tx<T>(
        &self,
        ctx: &Ctx,
        reg: &StmtRegistry,
        spec: &TxSpec<'_>,
        key: Option<&TxnKey<'_>>,
        f: impl FnOnce(&mut Tx<'_, '_>) -> Result<T, TxError>,
    ) -> Result<TxOutcome<T>, TxError> {
        check_spec(reg, spec, key)?;
        let pool = self
            .dbs
            .get(spec.family)
            .ok_or_else(|| TxError::NoConnection(spec.family.to_owned()))?;
        let ctx = ctx.with_timeout(spec.timeout);
        let mut conn = pool.get(&ctx)?;
        let mut begin = format!(
            "BEGIN TRANSACTION; SET LOCK_TIMEOUT {}",
            spec.lock_timeout_ms
        );
        if let Some(p) = spec.deadlock_priority {
            begin.push_str(&format!("; SET DEADLOCK_PRIORITY {p}"));
        }
        conn.batch(&ctx, &begin)?;
        let res = {
            let mut tx = Tx {
                ctx: &ctx,
                conn: &mut conn,
                reg,
                spec,
                limits: self.limits,
                names: BTreeMap::new(),
                trace: Vec::new(),
                log_result: None,
            };
            run_scope(&mut tx, spec, key, f)
        };
        match res {
            Ok((outcome, store)) => {
                if matches!(outcome, TxOutcome::Replayed(_)) || spec.kind == TxKind::Read {
                    rollback_quiet(&mut conn);
                    return Ok(outcome);
                }
                if let Some((sql, params)) = store
                    && let Err(e) = conn.query(&ctx, &sql, &params)
                {
                    rollback_quiet(&mut conn);
                    return Err(e.into());
                }
                if conn.batch(&ctx, "COMMIT TRANSACTION").is_err() {
                    return Err(TxError::Commit);
                }
                Ok(outcome)
            }
            Err(e) => {
                rollback_quiet(&mut conn);
                Err(e)
            }
        }
    }
}

type Store = Option<(String, Vec<Param>)>;

fn run_scope<T>(
    tx: &mut Tx<'_, '_>,
    spec: &TxSpec<'_>,
    key: Option<&TxnKey<'_>>,
    f: impl FnOnce(&mut Tx<'_, '_>) -> Result<T, TxError>,
) -> Result<(TxOutcome<T>, Store), TxError> {
    if let (Some(log), Some(k)) = (spec.txn_log, key) {
        match tx.claim(log, k)? {
            Claim::Fresh => {}
            Claim::Replay(r) => return Ok((TxOutcome::Replayed(r), None)),
            Claim::Conflict => return Err(TxError::Conflict),
        }
    }
    let v = f(tx)?;
    let store = match (spec.txn_log, key, tx.log_result.take()) {
        (Some(log), Some(k), Some(r)) => log.store_sql().map(|sql| {
            (
                sql,
                vec![Param::new("key", k.key), Param::new("result", r.as_str())],
            )
        }),
        _ => None,
    };
    Ok((TxOutcome::Done(v), store))
}

fn check_spec(
    reg: &StmtRegistry,
    spec: &TxSpec<'_>,
    key: Option<&TxnKey<'_>>,
) -> Result<(), TxError> {
    if !ops::TARGET_DBS.contains(&spec.family) {
        return Err(TxError::Spec(format!(
            "family {} is not a SMILE database",
            spec.family
        )));
    }
    if spec.allowed.is_empty() {
        return Err(TxError::Spec(format!("{} allows no statement", spec.name)));
    }
    if spec.lock_timeout_ms == 0 || spec.lock_timeout_ms > 600_000 {
        return Err(TxError::Spec("lock_timeout_ms must be 1..=600000".into()));
    }
    if spec
        .deadlock_priority
        .is_some_and(|p| !(-10..=10).contains(&p))
    {
        return Err(TxError::Spec("deadlock_priority must be -10..=10".into()));
    }
    match (spec.txn_log, key) {
        (Some(_), None) => return Err(TxError::Spec("a txn_log op needs a key".into())),
        (None, Some(_)) => return Err(TxError::Spec("a key needs a txn_log".into())),
        (Some(_), Some(_)) if spec.kind == TxKind::Read => {
            return Err(TxError::Spec("a read has no txn_log".into()));
        }
        _ => {}
    }
    for id in spec.allowed {
        let mut found = false;
        for s in reg.iter().filter(|s| s.id == *id) {
            found = true;
            if s.family != spec.family {
                return Err(TxError::Spec(format!(
                    "{id} belongs to {}, not {}",
                    s.family, spec.family
                )));
            }
        }
        if !found {
            return Err(TxError::Spec(format!("{id} is not registered")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
