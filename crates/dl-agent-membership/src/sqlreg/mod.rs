//! The two ways the module's SQL runs (RT-2055 R3). `legacy` sends each statement straight on
//! the module's own session. `registry` runs the same statements through the dl-agent-ops
//! executor ([`dl_agent_ops::exec::SqlExecutor`]): each session is one transaction on the SMILE
//! database, and every statement it sends must be a registered one ([`table`]): the registered
//! text, or the registered template with its holes filled by what their kind allows, with
//! parameters that have the registered names and types. Anything else is refused before it
//! reaches SQL Server. The module keeps its scheduler, its transport and its own connection
//! settings; the executor only borrows sessions from its own pool. The setting is
//! `membership.sql_mode` (`legacy` default | `registry`).
//!
//! The text is still produced by the module's builders in both modes (that is what keeps the
//! sha256 pins valid for both); the registry checks it, it does not generate it.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use dl_agent_ops::exec::tx::{Tx, TxError};
use dl_agent_ops::stmt::{Stmt, StmtKind, StmtRegistry};
use dl_tds::{Client, Param, Results};

use crate::smile::SmileError;
use crate::writer::applock::{BEGIN, COMMIT, ROLLBACK};
use crate::writer::session::{Called, Rec, Session};

pub mod export;
pub(crate) mod path;
pub mod table;

#[cfg(test)]
mod tests;

/// `membership.sql_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlMode {
    /// Each statement goes straight to the module's session (default).
    #[default]
    Legacy,
    /// Each session runs through the registry executor.
    Registry,
}

impl SqlMode {
    /// `legacy` or `registry`; anything else is `None`.
    pub fn parse(s: &str) -> Option<SqlMode> {
        match s.trim() {
            "legacy" => Some(SqlMode::Legacy),
            "registry" => Some(SqlMode::Registry),
            _ => None,
        }
    }

    /// The setting value.
    pub fn as_str(self) -> &'static str {
        match self {
            SqlMode::Legacy => "legacy",
            SqlMode::Registry => "registry",
        }
    }
}

/// What one statement sent: its text and each parameter as (name, declaration, value).
#[derive(Debug, Clone, PartialEq)]
pub struct WireCall {
    /// The statement text (the procedure name for a call).
    pub text: String,
    /// The parameters in order.
    pub params: Vec<(String, String, String)>,
}

/// Where a test collects the wire.
pub type WireLog = Arc<Mutex<Vec<WireCall>>>;

fn wire_of(text: &str, params: &[Param]) -> WireCall {
    WireCall {
        text: text.to_owned(),
        params: params
            .iter()
            .map(|p| {
                (
                    p.name().to_owned(),
                    p.declaration(),
                    format!("{:?}", p.value()),
                )
            })
            .collect(),
    }
}

/// The module's statements, built once.
pub fn statements() -> &'static StmtRegistry {
    &resolver().reg
}

/// The registered statement a runtime text stands for.
pub(crate) fn resolver() -> &'static Resolver {
    static RES: OnceLock<Resolver> = OnceLock::new();
    RES.get_or_init(|| Resolver::new(table::registry()))
}

/// Finds the registered statement of a runtime text and its parameters.
pub(crate) struct Resolver {
    reg: StmtRegistry,
    exact: HashMap<String, Vec<(String, Option<String>)>>,
    templates: Vec<(String, Option<String>)>,
    procs: HashMap<String, String>,
    ids: Vec<String>,
}

impl Resolver {
    fn new(reg: StmtRegistry) -> Resolver {
        let mut exact: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
        let (mut templates, mut procs, mut ids) = (Vec::new(), HashMap::new(), Vec::new());
        for st in reg.iter() {
            let key = (st.id.clone(), st.variant.clone());
            if !ids.contains(&st.id) {
                ids.push(st.id.clone());
            }
            if st.kind == StmtKind::Proc {
                procs.insert(st.text.clone(), st.id.clone());
            } else if st.holes.is_empty() {
                exact.entry(st.text.clone()).or_default().push(key);
            } else {
                templates.push(key);
            }
        }
        Resolver {
            reg,
            exact,
            templates,
            procs,
            ids,
        }
    }

    /// The ids of every statement (what a session may run).
    pub(crate) fn ids(&self) -> Vec<&str> {
        self.ids.iter().map(String::as_str).collect()
    }

    fn stmt(&self, key: &(String, Option<String>)) -> Option<&Stmt> {
        match &key.1 {
            Some(v) => self.reg.variant(&key.0, v),
            None => self.reg.get(&key.0),
        }
    }

    /// The statement of a text (a procedure name when `proc_call`) whose parameters fit.
    ///
    /// # Errors
    /// Nothing registered fits; what the closest candidate objected to.
    pub(crate) fn find(
        &self,
        text: &str,
        params: &[Param],
        proc_call: bool,
    ) -> Result<(String, Option<String>), String> {
        let names = BTreeMap::new();
        let mut why = "not a registered statement".to_owned();
        let mut candidates: Vec<(String, Option<String>)> = Vec::new();
        if proc_call {
            if let Some(id) = self.procs.get(text) {
                candidates.push((id.clone(), None));
            }
        } else {
            candidates.extend(self.exact.get(text).cloned().unwrap_or_default());
            candidates.extend(
                self.templates
                    .iter()
                    .filter(|k| {
                        self.stmt(k)
                            .is_some_and(|s| s.conforms(text, &names).is_ok())
                    })
                    .cloned(),
            );
        }
        for key in candidates {
            let Some(st) = self.stmt(&key) else { continue };
            match st.check_params(params) {
                Ok(()) => return Ok(key),
                Err(e) => why = e.message,
            }
        }
        Err(why)
    }
}

/// What a session runs statements on in the registry mode.
pub(crate) trait Gate {
    fn run_text(
        &mut self,
        key: &(String, Option<String>),
        text: &str,
        params: &[Param],
    ) -> Result<Results, TxError>;
    fn run_proc(&mut self, id: &str, name: &str, params: &[Param]) -> Result<Results, TxError>;
    fn lock_timeout(&mut self, ms: i32) -> Result<(), TxError>;
}

impl Gate for Tx<'_, '_> {
    fn run_text(
        &mut self,
        key: &(String, Option<String>),
        text: &str,
        params: &[Param],
    ) -> Result<Results, TxError> {
        self.stmt_checked(&key.0, key.1.as_deref(), text, params)
    }

    fn run_proc(&mut self, id: &str, name: &str, params: &[Param]) -> Result<Results, TxError> {
        self.call_checked(id, name, params)
    }

    fn lock_timeout(&mut self, ms: i32) -> Result<(), TxError> {
        self.set_lock_timeout(ms)
    }
}

fn refused(message: &str) -> dl_tds::Error {
    dl_tds::Error::Io(io::Error::other(format!("registry: {message}")))
}

/// The driver error behind a transaction error (the server's number survives).
pub(crate) fn to_tds(e: TxError) -> dl_tds::Error {
    match e {
        TxError::Db(dl_agent_ops::db::DbError::Tds(e)) => e,
        other => dl_tds::Error::Io(io::Error::other(other.to_string())),
    }
}

enum Be<'a> {
    Client(&'a mut Client),
    Gate(&'a mut dyn Gate),
    /// Resolves every statement and answers nothing (the exhaustive resolve test).
    Check,
}

/// One session of the module: the connection (legacy), the open transaction (registry) or
/// nothing but the check (tests). It speaks the driver's vocabulary so the module's code does
/// not change with the mode.
pub struct Db<'a> {
    be: Be<'a>,
    wire: Option<&'a WireLog>,
    aborted: bool,
}

impl<'a> Db<'a> {
    pub(crate) fn client(c: &'a mut Client, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Client(c),
            wire,
            aborted: false,
        }
    }

    pub(crate) fn gate(g: &'a mut dyn Gate, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Gate(g),
            wire,
            aborted: false,
        }
    }

    /// A session that only checks (statements must be registered; every answer is empty).
    #[doc(hidden)]
    pub fn check(wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Check,
            wire,
            aborted: false,
        }
    }

    /// Whether the module asked to roll the transaction back (registry mode).
    pub(crate) fn aborted(&self) -> bool {
        self.aborted
    }

    fn record(&self, text: &str, params: &[Param]) {
        if let Some(log) = self.wire {
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(wire_of(text, params));
        }
    }

    /// Runs a parameterized statement.
    pub fn query(&mut self, sql: &str, params: &[Param]) -> Result<Results, dl_tds::Error> {
        self.record(sql, params);
        let res = resolver();
        match &mut self.be {
            Be::Client(c) => c.query(sql, params),
            Be::Gate(g) => {
                let key = res.find(sql, params, false).map_err(|m| refused(&m))?;
                g.run_text(&key, sql, params).map_err(to_tds)
            }
            Be::Check => match res.find(sql, params, false) {
                Ok(_) => Ok(Results::default()),
                Err(m) => {
                    self.refuse(sql, &m);
                    Err(refused(&m))
                }
            },
        }
    }

    fn refuse(&self, text: &str, why: &str) {
        if let Some(log) = self.wire {
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(WireCall {
                    text: format!(
                        "refused: {why}: {}",
                        text.chars().take(120).collect::<String>()
                    ),
                    params: Vec::new(),
                });
        }
    }

    /// Runs a statement; the rows it affected.
    pub fn execute(&mut self, sql: &str, params: &[Param]) -> Result<u64, dl_tds::Error> {
        if let Be::Client(c) = &mut self.be {
            if let Some(log) = self.wire {
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(wire_of(sql, params));
            }
            return c.execute(sql, params);
        }
        self.query(sql, params).map(|r| r.rows_affected())
    }

    /// Calls a stored procedure.
    pub fn call(&mut self, procedure: &str, params: &[Param]) -> Result<Results, dl_tds::Error> {
        self.record(procedure, params);
        let res = resolver();
        match &mut self.be {
            Be::Client(c) => c.call(procedure, params),
            Be::Gate(g) => {
                let (id, _) = res.find(procedure, params, true).map_err(|m| refused(&m))?;
                g.run_proc(&id, procedure, params).map_err(to_tds)
            }
            Be::Check => match res.find(procedure, params, true) {
                Ok(_) => Ok(Results::default()),
                Err(m) => {
                    self.refuse(procedure, &m);
                    Err(refused(&m))
                }
            },
        }
    }

    /// A plain batch (transaction control, `SET` options). In the registry mode the transaction
    /// belongs to the executor: `BEGIN` and `COMMIT` are left to it, a `ROLLBACK` makes it roll back, and
    /// `SET LOCK_TIMEOUT n` becomes its lock-timeout call. Nothing else is a batch.
    pub fn batch(&mut self, sql: &str) -> Result<Results, dl_tds::Error> {
        let (aborted, out) = match &mut self.be {
            Be::Client(c) => return c.batch(sql),
            Be::Gate(g) => {
                if sql == BEGIN || sql == COMMIT {
                    (false, Ok(Results::default()))
                } else if sql == ROLLBACK {
                    (true, Ok(Results::default()))
                } else if let Some(ms) = lock_timeout_of(sql) {
                    (
                        false,
                        g.lock_timeout(ms)
                            .map(|()| Results::default())
                            .map_err(to_tds),
                    )
                } else {
                    (
                        false,
                        Err(refused("a batch other than transaction control")),
                    )
                }
            }
            Be::Check => (false, Ok(Results::default())),
        };
        self.aborted |= aborted;
        out
    }

    /// The server answers a ping (the legacy session only; the registry pings its pool).
    pub fn ping(&mut self) -> Result<(), dl_tds::Error> {
        match &mut self.be {
            Be::Client(c) => c.ping(),
            _ => Ok(()),
        }
    }
}

/// `SET LOCK_TIMEOUT n` as the module sends it.
fn lock_timeout_of(sql: &str) -> Option<i32> {
    let n: i32 = sql.rsplit(' ').next()?.parse().ok()?;
    (crate::smile::lock_timeout_sql(n) == sql).then_some(n)
}

fn first(r: Results) -> Vec<Rec> {
    r.into_sets()
        .into_iter()
        .next()
        .map(|s| s.into_rows().into_iter().map(Rec::from_row).collect())
        .unwrap_or_default()
}

impl Session for Db<'_> {
    fn rows(&mut self, sql: &str, params: &[Param]) -> Result<Vec<Rec>, SmileError> {
        self.query(sql, params)
            .map(first)
            .map_err(|e| SmileError::from_tds(&e))
    }

    fn execute(&mut self, sql: &str, params: &[Param]) -> Result<u64, SmileError> {
        Db::execute(self, sql, params).map_err(|e| SmileError::from_tds(&e))
    }

    fn call(&mut self, procedure: &str, params: &[Param]) -> Result<Called, SmileError> {
        let r = Db::call(self, procedure, params).map_err(|e| SmileError::from_tds(&e))?;
        let status = r.return_status();
        Ok(Called {
            rows: first(r),
            status,
        })
    }

    fn batch(&mut self, sql: &str) -> Result<(), SmileError> {
        Db::batch(self, sql)
            .map(|_| ())
            .map_err(|e| SmileError::from_tds(&e))
    }
}
