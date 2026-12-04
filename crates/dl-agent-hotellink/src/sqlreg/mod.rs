//! The two ways the module's SQL runs (RT-2055 R4). `legacy` sends each statement straight on a
//! session of the module's pool. `registry` runs the same statements through the dl-agent-ops
//! executor ([`dl_agent_ops::exec::SqlExecutor`]) on sessions borrowed from that same pool: each
//! repository call is one transaction on SMILE_FO, and every statement it sends must be a registered
//! one ([`table`]): the registered text, or the registered template with its holes filled by what
//! their kind allows, with parameters that have the registered names and types. Anything else is
//! refused before it reaches SQL Server. The module keeps its job loop, its hub protocol, its queue
//! and its pool (login, transport ladder); the executor only borrows sessions. The setting is
//! `modules.hotellink.sql_mode` (`legacy` default | `registry`).
//!
//! The text is still produced by the module's own constants and builders ([`crate::pms::sql`]) in
//! both modes, so the sha256 pins stay valid for both; the registry checks it, it does not generate it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use dl_agent_ops::exec::tx::Tx;
use dl_agent_ops::stmt::{Stmt, StmtRegistry};
use dl_tds::{Client, Param, Results};

use crate::error::{Error, Result};

pub mod export;
pub(crate) mod path;
pub mod table;

#[cfg(test)]
mod tests;

/// `hotellink.sql_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlMode {
    /// Each statement goes straight to a session of the module's pool (default).
    #[default]
    Legacy,
    /// Each repository call runs through the registry executor.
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
    /// The statement text.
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
    static RES: std::sync::OnceLock<Resolver> = std::sync::OnceLock::new();
    RES.get_or_init(|| Resolver::new(table::registry()))
}

/// A registered statement: id and variant.
pub(crate) type Key = (String, Option<String>);

/// Finds the registered statement of a runtime text and its parameters.
pub(crate) struct Resolver {
    reg: StmtRegistry,
    exact: HashMap<String, Vec<Key>>,
    templates: Vec<Key>,
    ids: Vec<String>,
}

impl Resolver {
    fn new(reg: StmtRegistry) -> Resolver {
        let mut exact: HashMap<String, Vec<Key>> = HashMap::new();
        let (mut templates, mut ids) = (Vec::new(), Vec::new());
        for st in reg.iter() {
            let key = (st.id.clone(), st.variant.clone());
            if !ids.contains(&st.id) {
                ids.push(st.id.clone());
            }
            if st.holes.is_empty() {
                exact.entry(st.text.clone()).or_default().push(key);
            } else {
                templates.push(key);
            }
        }
        Resolver {
            reg,
            exact,
            templates,
            ids,
        }
    }

    /// The ids of every statement (what a session may run).
    pub(crate) fn ids(&self) -> Vec<&str> {
        self.ids.iter().map(String::as_str).collect()
    }

    pub(crate) fn stmt(&self, key: &Key) -> Option<&Stmt> {
        match &key.1 {
            Some(v) => self.reg.variant(&key.0, v),
            None => self.reg.get(&key.0),
        }
    }

    /// Whether some registered statement (exact or template) stands for `text`.
    #[cfg(test)]
    pub(crate) fn covers(&self, text: &str) -> bool {
        let names = BTreeMap::new();
        self.exact.contains_key(text)
            || self
                .templates
                .iter()
                .filter_map(|k| self.stmt(k))
                .any(|s| s.conforms(text, &names).is_ok())
    }

    /// The statement of a text whose parameters fit.
    ///
    /// # Errors
    /// Nothing registered fits; what the closest candidate objected to.
    pub(crate) fn find(&self, text: &str, params: &[Param]) -> std::result::Result<Key, String> {
        let names = BTreeMap::new();
        let mut why = "not a registered statement".to_owned();
        let mut candidates: Vec<Key> = self.exact.get(text).cloned().unwrap_or_default();
        candidates.extend(
            self.templates
                .iter()
                .filter(|k| {
                    self.stmt(k)
                        .is_some_and(|s| s.conforms(text, &names).is_ok())
                })
                .cloned(),
        );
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
    fn run_text(&mut self, key: &Key, text: &str, params: &[Param]) -> Result<Results>;
}

impl Gate for Tx<'_, '_> {
    fn run_text(&mut self, key: &Key, text: &str, params: &[Param]) -> Result<Results> {
        self.stmt_checked(&key.0, key.1.as_deref(), text, params)
            .map_err(path::tx_error)
    }
}

enum Be<'a> {
    Client(&'a mut Client),
    Gate(&'a mut dyn Gate),
    /// Resolves every statement and answers nothing (the exhaustive resolve test).
    Check,
}

/// One session of the module: a pooled connection (legacy), the open transaction (registry) or
/// nothing but the check (tests). It speaks the driver's vocabulary so the repository's code
/// does not change with the mode.
pub struct Db<'a> {
    be: Be<'a>,
    wire: Option<&'a WireLog>,
}

impl<'a> Db<'a> {
    pub(crate) fn client(c: &'a mut Client, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Client(c),
            wire,
        }
    }

    pub(crate) fn gate(g: &'a mut dyn Gate, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Gate(g),
            wire,
        }
    }

    /// A session that only checks (statements must be registered; every answer is empty).
    #[doc(hidden)]
    pub fn check(wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Check,
            wire,
        }
    }

    fn record(&self, text: &str, params: &[Param]) {
        if let Some(log) = self.wire {
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(wire_of(text, params));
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

    /// Runs a parameterized statement.
    ///
    /// # Errors
    /// The server or the driver; in the registry mode also a statement or parameter that is not
    /// registered (nothing is sent).
    pub fn query(&mut self, sql: &str, params: &[Param]) -> Result<Results> {
        self.record(sql, params);
        let res = resolver();
        match &mut self.be {
            Be::Client(c) => Ok(c.query(sql, params)?),
            Be::Gate(g) => {
                let key = res
                    .find(sql, params)
                    .map_err(|m| Error::other(format!("registry: {m}")))?;
                g.run_text(&key, sql, params)
            }
            Be::Check => match res.find(sql, params) {
                Ok(_) => Ok(Results::default()),
                Err(m) => {
                    self.refuse(sql, &m);
                    Err(Error::other(format!("registry: {m}")))
                }
            },
        }
    }

    /// Runs a statement; the rows it affected.
    ///
    /// # Errors
    /// As [`Db::query`].
    pub fn execute(&mut self, sql: &str, params: &[Param]) -> Result<u64> {
        if let Be::Client(c) = &mut self.be {
            if let Some(log) = self.wire {
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(wire_of(sql, params));
            }
            return Ok(c.execute(sql, params)?);
        }
        self.query(sql, params).map(|r| r.rows_affected())
    }
}
