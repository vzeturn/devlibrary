//! The two ways the module's read SQL runs (RT-2017 R5, ADR 0013 appendix E). `legacy` sends each
//! statement straight on the store connection, as before. `registry` runs the same statements
//! through the dl-agent-ops executor ([`dl_agent_ops::exec::SqlExecutor`]): every statement is one
//! read transaction (rolled back) on sessions of the store's own `pda_sync` login, and it must be a
//! registered one ([`table`]): the registered text, or the registered text with its database
//! placeholder filled by a bracketed `[A-Za-z0-9_]+` name, with parameters of the registered names
//! and types. Anything else is refused before it reaches SQL Server. The setting is
//! `modules.pda-sync.sql_mode` (`legacy` default | `registry`).
//!
//! The covered reads are the read-only verbs: `pos.revenue_summary`, `pos.bills`, the PO number
//! read, `fo.hotel_date`, `fo.inhouse_search`, `fo.ar_search`, `fo.guest_picture` and the meal
//! package and group reads. The write verbs (R6a money, R6b txn, R6c every other command verb) are
//! admitted statement by statement on their own command transaction ([`guard`]). Capture,
//! bootstrap, staff and the legacy export (its own read connection) run as before in both modes. The text is still produced by the module's
//! constants and builders, so the sha256 pins stay valid for both; the registry checks it, it does
//! not generate it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use dl_agent_ops::stmt::{Stmt, StmtRegistry};
use dl_tds::{Client, Param, Results};

use super::error::{CommandError, Result, check_ctx};
use super::sql::{self, COMMAND_TIMEOUT};
use super::sql_store::ConfigSource;
use crate::util::ctx::Ctx;

pub mod export;
pub mod guard;
pub(crate) mod path;
pub mod samples;
pub mod table;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_r6b;
#[cfg(test)]
mod tests_r6c;

use path::RegistryPath;

/// The command verbs whose statements registry mode admits on the command's own connection and
/// transaction (RT-2017 R6a, [`guard`]): the order money verbs and the money card verbs. The
/// other command verbs are in [`R6B_VERBS`] and [`R6C_VERBS`].
pub const COVERED_VERBS: [&str; 23] = [
    "order.tender_add",
    "order.tender_remove",
    "order.room_charge",
    "order.check_close",
    "order.check_reopen",
    "order.check_void_closed",
    "order.foc_settle",
    "order.discount_apply",
    "order.discount_remove",
    "order.tip_add",
    "order.rounding_set",
    "moneycard.issue",
    "moneycard.topup",
    "moneycard.pay",
    "moneycard.payvoid",
    "moneycard.balance",
    "order.giftcard_tender",
    "order.tender_giftcard",
    "order.currency_tender",
    "order.tender_foreign",
    "order.tender_deposit",
    "order.deposit_settle",
    "member.points_balance",
];

/// The verbs RT-2017 R6b adds the same way: the `txn.*` verbs (snapshot, shift, cash, counters,
/// room charge), the Front Office batch post, the A/R post and corrections, and the two reads
/// `pos.stock_balance` and `pos.order_residue` ([`table`], `table_txn.rs`).
pub const R6B_VERBS: [&str; 14] = [
    "txn.snapshot",
    "txn.shift_open",
    "txn.shift_close",
    "txn.cash_in",
    "txn.cash_out",
    "txn.counters",
    "txn.room_charge",
    "txn.room_charge_void",
    "txn.fo_post_batch",
    "txn.ar_post_invoice",
    "txn.ar_unapply",
    "txn.ar_folio_transfer",
    "pos.stock_balance",
    "pos.order_residue",
];

/// The verbs RT-2017 R6c adds the same way, so no command verb runs legacy-only in registry mode:
/// the non-money order verbs, the table verbs, KDS and reservations, `master.upsert` (every
/// allow-listed entity and the cashier), the stock writes, the meal check write-back, the tip
/// group snapshot, and the two sync verbs that send no store statement at all (`sync.verify`,
/// `sync.resnapshot`: in registry mode any store statement of theirs would be refused).
pub const R6C_VERBS: [&str; 30] = [
    "order.check_open",
    "order.item_post",
    "order.send",
    "order.item_void",
    "order.covers",
    "order.combo.post",
    "order.item_note",
    "order.item_qty",
    "order.table_change",
    "order.table_transfer",
    "order.check_merge",
    "order.items_move",
    "order.check_split",
    "order.check_cancel_empty",
    "order.check_owner",
    "order.check_lock",
    "order.po_number",
    "kds.line_state",
    "reservation.save",
    "reservation.cancel",
    "master.upsert",
    "pos.meal_check_post",
    "pos.tip_group_sync",
    "txn.stock_deplete",
    "txn.stock_restore",
    "txn.stock_count",
    "txn.stock_receipt",
    "txn.stock_issue",
    "sync.verify",
    "sync.resnapshot",
];

/// Whether registry mode admits the statements of `command_type` ([`COVERED_VERBS`],
/// [`R6B_VERBS`], [`R6C_VERBS`]).
pub fn covered(command_type: &str) -> bool {
    COVERED_VERBS.contains(&command_type)
        || R6B_VERBS.contains(&command_type)
        || R6C_VERBS.contains(&command_type)
}

/// `modules.pda-sync.sql_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlMode {
    /// Each statement goes straight to the store connection (default).
    #[default]
    Legacy,
    /// Each covered read runs through the registry executor.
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

    /// The setting as bound: absent is `legacy`, otherwise as [`SqlMode::parse`].
    pub fn setting(value: Option<&str>) -> Option<SqlMode> {
        value.map_or(Some(SqlMode::Legacy), SqlMode::parse)
    }

    /// The mode a source starts with before `with_sql_mode`: `legacy`. The test-only feature
    /// `test-sql-mode` lets the live SQL tests choose it with `PDA_SYNC_TEST_SQL_MODE`.
    pub(crate) fn initial() -> SqlMode {
        #[cfg(feature = "test-sql-mode")]
        if let Ok(v) = std::env::var("PDA_SYNC_TEST_SQL_MODE") {
            return SqlMode::parse(&v).expect("PDA_SYNC_TEST_SQL_MODE is legacy or registry");
        }
        SqlMode::Legacy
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

impl WireCall {
    /// The call as recorded: the text and each parameter's name, declaration and value.
    pub fn of(text: &str, params: &[Param]) -> WireCall {
        wire_of(text, params)
    }
}

/// Appends one call to a wire log.
pub(crate) fn push(log: &WireLog, call: WireCall) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(call);
}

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

/// The module's registered statements, built once.
pub fn statements() -> &'static StmtRegistry {
    &resolver().reg
}

pub(crate) fn resolver() -> &'static Resolver {
    static RES: OnceLock<Resolver> = OnceLock::new();
    RES.get_or_init(|| Resolver::new(table::registry()))
}

/// A registered statement: id and variant.
pub(crate) type Key = (String, Option<String>);

/// The database names a text fills its placeholders with.
pub(crate) type Names = BTreeMap<String, String>;

/// Finds the registered statement of a runtime text and its parameters.
pub(crate) struct Resolver {
    reg: StmtRegistry,
    exact: HashMap<String, Vec<Key>>,
    templates: Vec<Key>,
}

impl Resolver {
    fn new(reg: StmtRegistry) -> Resolver {
        let mut exact: HashMap<String, Vec<Key>> = HashMap::new();
        let mut templates = Vec::new();
        for st in reg.iter() {
            let key = (st.id.clone(), st.variant.clone());
            if st.dynamic_dbs.is_empty() && st.holes.is_empty() {
                exact.entry(st.text.clone()).or_default().push(key);
            } else {
                templates.push(key);
            }
        }
        Resolver {
            reg,
            exact,
            templates,
        }
    }

    pub(crate) fn stmt(&self, key: &Key) -> Option<&Stmt> {
        match &key.1 {
            Some(v) => self.reg.variant(&key.0, v),
            None => self.reg.get(&key.0),
        }
    }

    /// The statement of a text whose parameters fit, and the database names it carries. A
    /// template's typed database hole takes only the name `chosen` holds for it (the one the verb
    /// resolved, [`guard::choose_db`]).
    ///
    /// # Errors
    /// Nothing registered fits; what the closest candidate objected to.
    pub(crate) fn find(
        &self,
        text: &str,
        params: &[Param],
        chosen: &Names,
    ) -> std::result::Result<(Key, Names), String> {
        let mut why = "not a registered statement".to_owned();
        let mut candidates: Vec<(Key, Names)> = self
            .exact
            .get(text)
            .into_iter()
            .flatten()
            .map(|k| (k.clone(), Names::new()))
            .collect();
        for key in &self.templates {
            let Some(st) = self.stmt(key) else { continue };
            // A template with typed holes (RT-2017 R6b): the module filled them; the text must be
            // the template with each hole holding what its kind allows.
            if !st.holes.is_empty() {
                if st.conforms(text, chosen).is_ok() {
                    candidates.push((key.clone(), Names::new()));
                }
                continue;
            }
            if let Some(names) = db_names(&st.text, &st.dynamic_dbs, text)
                && st.conforms(text, &names).is_ok()
            {
                candidates.push((key.clone(), names));
            }
        }
        for (key, names) in candidates {
            let Some(st) = self.stmt(&key) else { continue };
            match st.check_params(params) {
                Ok(()) => return Ok((key, names)),
                Err(e) => why = e.message,
            }
        }
        Err(why)
    }
}

/// The names a runtime text puts where `template` has its `{placeholder}` tokens: each token
/// must stand as `[name]` and the literal text around it must be the template's. `None` when
/// the text does not have the template's shape; the name itself is validated by
/// [`Stmt::conforms`] (it re-renders the template and compares).
fn db_names(template: &str, placeholders: &[String], text: &str) -> Option<Names> {
    let mut names = Names::new();
    let (mut t, mut r) = (template, text);
    loop {
        let next = placeholders
            .iter()
            .filter_map(|ph| t.find(&format!("{{{ph}}}")).map(|i| (i, ph)))
            .min_by_key(|(i, _)| *i);
        let Some((i, ph)) = next else {
            return (t == r).then_some(names);
        };
        r = r.strip_prefix(&t[..i])?.strip_prefix('[')?;
        let end = r.find(']')?;
        let name = &r[..end];
        if names.get(ph).is_some_and(|n| n != name) {
            return None;
        }
        names.insert(ph.clone(), name.to_owned());
        r = &r[end + 1..];
        t = &t[i + ph.len() + 2..];
    }
}

/// What a read sends its statements on: the store connection or a [`Db`].
pub trait Reader {
    /// Runs `sql` with `params` and reads every result set (`sql::query`).
    ///
    /// # Errors
    /// The server or the driver; on a registry session also a statement or parameter that is
    /// not registered (nothing is sent).
    fn read(&mut self, sql: &str, params: &[Param], ctx: &Ctx) -> Result<Results>;

    /// The time each following statement may take.
    ///
    /// # Errors
    /// The driver refused the setting (legacy connection).
    fn set_read_timeout(&mut self, timeout: Duration) -> Result<()>;
}

impl Reader for Client {
    fn read(&mut self, text: &str, params: &[Param], ctx: &Ctx) -> Result<Results> {
        sql::query(self, text, params, ctx)
    }

    fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        Ok(self.set_timeout(Some(timeout))?)
    }
}

enum Be<'a> {
    Client(&'a mut Client),
    Registry(&'a RegistryPath),
    /// Resolves every statement and answers nothing (the resolve tests).
    Check,
}

/// One read session of the module: the store connection (legacy), the registry executor or
/// nothing but the check (tests). It speaks [`Reader`], so the read code does not change with
/// the mode.
pub struct Db<'a> {
    be: Be<'a>,
    wire: Option<&'a WireLog>,
    timeout: Duration,
}

impl<'a> Db<'a> {
    /// A session on the store connection `c` (legacy).
    pub(crate) fn client(c: &'a mut Client, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Client(c),
            wire,
            timeout: COMMAND_TIMEOUT,
        }
    }

    pub(crate) fn registry(p: &'a RegistryPath, wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Registry(p),
            wire,
            timeout: COMMAND_TIMEOUT,
        }
    }

    /// A session that only checks (statements must be registered; every answer is empty).
    #[doc(hidden)]
    pub fn check(wire: Option<&'a WireLog>) -> Db<'a> {
        Db {
            be: Be::Check,
            wire,
            timeout: COMMAND_TIMEOUT,
        }
    }

    fn push(&self, call: WireCall) {
        if let Some(log) = self.wire {
            push(log, call);
        }
    }
}

fn refused(why: &str) -> CommandError {
    CommandError::invalid(format!("registry: {why}"))
}

impl Reader for Db<'_> {
    /// The wire is recorded where each mode sends: legacy right before the statement goes on the
    /// store connection, registry inside the executor's transaction once the statement has passed
    /// the registry and gone to the server, so a refused statement is never recorded as sent.
    fn read(&mut self, text: &str, params: &[Param], ctx: &Ctx) -> Result<Results> {
        match &mut self.be {
            Be::Client(c) => {
                check_ctx(ctx)?;
                if let Some(log) = self.wire {
                    push(log, wire_of(text, params));
                }
                sql::query(c, text, params, ctx)
            }
            Be::Registry(p) => {
                check_ctx(ctx)?;
                let (key, names) =
                    guard::find(text, params, &guard::chosen()).map_err(|m| refused(&m))?;
                p.read(&key, &names, text, params, self.timeout, self.wire, ctx)
            }
            Be::Check => match guard::find(text, params, &guard::chosen()) {
                Ok(_) => {
                    self.push(wire_of(text, params));
                    Ok(Results::default())
                }
                Err(m) => {
                    self.push(WireCall {
                        text: format!(
                            "refused: {m}: {}",
                            text.chars().take(120).collect::<String>()
                        ),
                        params: Vec::new(),
                    });
                    Err(refused(&m))
                }
            },
        }
    }

    fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        match &mut self.be {
            Be::Client(c) => Ok(c.set_timeout(Some(timeout))?),
            _ => {
                self.timeout = timeout;
                Ok(())
            }
        }
    }
}

/// The executor of a source, built on its first registry read (the connection settings may not
/// be readable yet when the module starts); a failed build is tried again on the next read.
///
/// Clones share the executor: the module builds one cell and hands it to every source, so the
/// store sees at most one pool per SMILE family (3 x 4 sessions), not one per source.
#[derive(Default, Clone)]
pub struct RegistryCell(Arc<Mutex<Option<Arc<RegistryPath>>>>);

impl RegistryCell {
    pub(crate) fn get(&self, config: &ConfigSource) -> Result<Arc<RegistryPath>> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = slot.as_ref() {
            return Ok(Arc::clone(p));
        }
        let p = Arc::new(RegistryPath::new(config)?);
        *slot = Some(Arc::clone(&p));
        Ok(p)
    }
}
