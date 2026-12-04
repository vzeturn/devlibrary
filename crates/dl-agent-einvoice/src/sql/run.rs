//! The two ways the module's SQL runs (RT-2055 R2): `legacy` sends each statement straight
//! on the module's own session, `registry` sends the same statement through the
//! dl-agent-ops executor ([`dl_agent_ops::exec::SqlExecutor`]) from the registered text. The
//! module keeps its scheduler, its transport and its own connection settings (sealed DSN
//! with its transport ladder, or a `sql.json` pool): the executor only borrows sessions
//! from them. The setting is `einvoice.sql_mode` (`legacy` default | `registry`).
//!
//! Both paths take the same [`Call`]; the text comes from the statement registry in both,
//! so the only thing that can differ is how the typed parameters are built. The recorded
//! wire (`Sql::with_wire_recorder`) lets `tests/registry_wire.rs` prove they do not.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use dl_agent_ops::ctx::Ctx;
use dl_agent_ops::db::Pools;
use dl_agent_ops::exec::tx::{TxError, TxKind, TxOutcome, TxSpec};
use dl_agent_ops::exec::{Limits, SqlExecutor};
use dl_agent_ops::log::Logger;
use dl_agent_ops::ops::Manifest;
use dl_agent_ops::provision::{ProvisionExecutor, ProvisionOp, ProvisionScript};
use dl_agent_ops::stmt::StmtRegistry;
use dl_json::{Map, Value as J};
use dl_tds::{Param, Results};
use dl_time::{DateTime, OffsetDateTime};

use super::Sql;
use super::stmts::{self, Fam, Q};
use crate::install::{
    FO_STATIC_PRED, FoProbe, SCRIPTS, WRITEBACK_SCRIPT, rewrite_create_or_alter, split_batches,
    substitute_fo_tokens,
};

/// `einvoice.sql_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlMode {
    /// Each statement goes straight to the module's session (default).
    #[default]
    Legacy,
    /// Each statement goes through the registry executor.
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

/// One argument, built once and turned into the driver parameter (legacy) or the JSON the
/// executor binds (registry).
#[derive(Debug, Clone)]
pub(crate) enum Arg<'a> {
    Str(&'a str),
    OptStr(Option<&'a str>),
    I64(i64),
    U8(u8),
    Bool(bool),
    Naive(DateTime),
    OptTime(Option<OffsetDateTime>),
}

impl Arg<'_> {
    fn param(&self, name: &str) -> Param {
        match self {
            Arg::Str(s) => Param::new(name, *s),
            Arg::OptStr(s) => Param::new(name, *s),
            Arg::I64(n) => Param::new(name, *n),
            Arg::U8(n) => Param::new(name, *n),
            Arg::Bool(b) => Param::new(name, *b),
            Arg::Naive(t) => Param::new(name, *t),
            Arg::OptTime(t) => Param::new(name, *t),
        }
    }

    fn json(&self) -> J {
        match self {
            Arg::Str(s) => J::from(*s),
            Arg::OptStr(s) => s.map_or(J::Null, J::from),
            Arg::I64(n) => J::from(*n),
            Arg::U8(n) => J::from(i64::from(*n)),
            Arg::Bool(b) => J::from(*b),
            // The executor binds datetime2 from ISO text with an offset, as the instant in UTC.
            Arg::Naive(t) => J::from(format!("{t}Z")),
            Arg::OptTime(t) => t.map_or(J::Null, |t| J::from(t.to_rfc3339())),
        }
    }
}

/// One statement call.
pub(crate) struct Call<'a> {
    q: Q,
    fam: Fam,
    variant: Option<&'static str>,
    sp: Option<&'a str>,
    args: Vec<(&'static str, Arg<'a>)>,
}

impl<'a> Call<'a> {
    pub(crate) fn new(q: Q, source: &str) -> Call<'a> {
        Call {
            q,
            fam: Fam::of_source(source),
            variant: None,
            sp: None,
            args: Vec::new(),
        }
    }

    pub(crate) fn variant(mut self, v: &'static str) -> Call<'a> {
        self.variant = Some(v);
        self
    }

    /// The procedure the text names.
    pub(crate) fn sp(mut self, name: &'a str) -> Call<'a> {
        self.sp = Some(name);
        self
    }

    pub(crate) fn arg(mut self, name: &'static str, a: Arg<'a>) -> Call<'a> {
        self.args.push((name, a));
        self
    }
}

/// The rendered text of statement `id` (test helper; `sp` fills the procedure slot).
#[doc(hidden)]
pub fn registry_text(id: &str, variant: Option<&str>, sp: Option<&str>) -> String {
    let st = match variant {
        Some(v) => statements().variant(id, v),
        None => statements().get(id),
    }
    .expect("a registered statement");
    let mut names = BTreeMap::new();
    for slot in &st.proc_slots {
        names.insert(slot.clone(), sp.expect("a procedure name").to_owned());
    }
    st.render(&names).expect("renders")
}

/// The module's statements, built once.
pub(crate) fn statements() -> &'static StmtRegistry {
    static REG: OnceLock<StmtRegistry> = OnceLock::new();
    REG.get_or_init(stmts::registry)
}

/// The executor over the module's own sessions.
pub(crate) struct RegistryPath {
    exec: SqlExecutor,
    prov: ProvisionExecutor,
}

impl RegistryPath {
    fn new(dbs: Pools) -> Result<RegistryPath, String> {
        let manifest = Manifest::load().map_err(|e| format!("agent: op manifest: {e}"))?;
        Ok(RegistryPath {
            prov: ProvisionExecutor { pools: dbs.clone() },
            exec: SqlExecutor {
                manifest: Arc::new(manifest),
                dbs,
                limits: Limits::default(),
                log: Logger::discard(),
            },
        })
    }
}

fn to_tds(e: TxError) -> dl_tds::Error {
    match e {
        TxError::Db(dl_agent_ops::db::DbError::Tds(e)) => e,
        other => dl_tds::Error::Io(io::Error::other(other.to_string())),
    }
}

impl Sql {
    /// Picks how statements run. `Registry` builds the executor's pools over this module's own
    /// sessions; it fails only when the embedded op manifest does not load.
    ///
    /// # Errors
    /// The embedded op manifest does not load.
    pub fn with_mode(mut self, mode: SqlMode) -> Result<Sql, String> {
        self.registry = None;
        if mode == SqlMode::Registry {
            let mut dbs = Pools::new();
            let fo = self.fo.pool(Fam::Fo.db());
            // One database holds both sources: one pool serves both families.
            let pos = match &self.pos {
                Some(p) => p.pool(Fam::Pos.db()),
                None => fo.clone(),
            };
            if let Some(p) = fo {
                dbs.insert(Fam::Fo.db().to_owned(), p);
            }
            if let Some(p) = pos {
                dbs.insert(Fam::Pos.db().to_owned(), p);
            }
            self.registry = Some(RegistryPath::new(dbs)?);
        }
        Ok(self)
    }

    /// The mode in force.
    pub fn mode(&self) -> SqlMode {
        if self.registry.is_some() {
            SqlMode::Registry
        } else {
            SqlMode::Legacy
        }
    }

    /// Records the (text, parameters) of every statement, whichever path sends it.
    #[must_use]
    pub fn with_wire_recorder(mut self, log: WireLog) -> Sql {
        self.wire = Some(log);
        self
    }

    fn record(&self, w: WireCall) {
        if let Some(log) = &self.wire {
            log.lock().unwrap_or_else(PoisonError::into_inner).push(w);
        }
    }

    fn names<'a>(c: &Call<'a>) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        if let (Some(slot), Some(sp)) = (stmts::proc_slot(c.q), c.sp) {
            m.insert(slot.to_owned(), sp.to_owned());
        }
        m
    }

    /// Sends a statement and hands back its results.
    pub(crate) fn run(&self, c: &Call<'_>, timeout: Duration) -> Result<Results, dl_tds::Error> {
        self.send(c, timeout, false)
            .map(|r| r.expect("a read returns results"))
    }

    /// Sends a statement that writes (`EXEC sp` that returns no rows).
    pub(crate) fn run_write(&self, c: &Call<'_>, timeout: Duration) -> Result<(), dl_tds::Error> {
        self.send(c, timeout, true).map(|_| ())
    }

    fn send(
        &self,
        c: &Call<'_>,
        timeout: Duration,
        write: bool,
    ) -> Result<Option<Results>, dl_tds::Error> {
        let name = stmts::op_name(c.q, c.fam).expect("the call names an op of its database");
        let Some(rp) = &self.registry else {
            let st = match c.variant {
                Some(v) => statements().variant(name, v),
                None => statements().get(name),
            }
            .expect("every call is registered");
            let text = st
                .render(&Self::names(c))
                .map_err(|e| dl_tds::Error::Io(io::Error::other(e.to_string())))?;
            let params: Vec<Param> = c.args.iter().map(|(n, a)| a.param(n)).collect();
            self.record(wire_of(&text, &params));
            return self.conn_of(c.fam).with(timeout, |s| {
                if write {
                    s.execute(&text, &params).map(|_| None)
                } else {
                    s.query(&text, &params).map(Some)
                }
            });
        };
        let mut args = Map::new();
        for (n, a) in &c.args {
            args.insert(*n, a.json());
        }
        let kind = if write { TxKind::Write } else { TxKind::Read };
        let allowed = [name];
        let mut spec = TxSpec::new(name, c.fam.db(), kind, &allowed);
        spec.timeout = timeout;
        spec.lock_timeout_ms =
            u32::try_from(timeout.as_millis().clamp(1, 600_000)).unwrap_or(600_000);
        let out = rp
            .exec
            .tx(&Ctx::background(), statements(), &spec, None, |tx| {
                if let (Some(slot), Some(sp)) = (stmts::proc_slot(c.q), c.sp) {
                    tx.set_proc_name(slot, sp);
                }
                if self.wire.is_some() {
                    let (text, params) = tx.prepare(name, c.variant, &args)?;
                    self.record(wire_of(&text, &params));
                }
                tx.stmt_raw(name, c.variant, &args)
            });
        match out {
            Ok(TxOutcome::Done(r)) => Ok(Some(r)),
            Ok(TxOutcome::Replayed(_)) => Err(dl_tds::Error::Io(io::Error::other(
                "registry executor replayed a statement without a log",
            ))),
            Err(e) => Err(to_tds(e)),
        }
    }

    fn conn_of(&self, fam: Fam) -> &super::conn::Conn {
        match (fam, &self.pos) {
            (Fam::Pos, Some(p)) => p,
            _ => &self.fo,
        }
    }

    /// Pings FO, and POS when it has its own database, on the sessions the mode uses.
    pub(crate) fn ping_all(&self, timeout: Duration) -> Result<(), String> {
        let Some(rp) = &self.registry else {
            unreachable!("ping_all is the registry path");
        };
        let ctx = Ctx::background().with_timeout(timeout);
        for (fam, label) in [(Fam::Fo, "FO"), (Fam::Pos, "POS")] {
            if fam == Fam::Pos && self.pos.is_none() {
                break;
            }
            let pool = rp
                .exec
                .dbs
                .get(fam.db())
                .ok_or_else(|| format!("agent: ping {label} source: no connection"))?;
            let mut conn = pool
                .get(&ctx)
                .map_err(|e| format!("agent: ping {label} source: {e}"))?;
            conn.set_timeout(Some(timeout))
                .and_then(|()| conn.ping())
                .map_err(|e| format!("agent: ping {label} source: {e}"))?;
        }
        Ok(())
    }

    /// Whether SQL Server is older than 2012 (or compatibility level below 110): the
    /// 2008-compatible procedures are needed (`fo.hotel.get.serverVersion`).
    fn needs_legacy(&self, source: &str, timeout: Duration) -> Result<bool, String> {
        let ctx = |e: &dyn std::fmt::Display| format!("agent: read SQL Server version: {e}");
        let rs = self
            .run(&Call::new(Q::Version, source), timeout)
            .map_err(|e| ctx(&e))?;
        let row = rs.rows().first().ok_or_else(|| ctx(&"no row"))?;
        let version: String = row.get(0).map_err(|e| ctx(&e))?;
        let compat: i32 = row.get(1).map_err(|e| ctx(&e))?;
        crate::legacy::needs_legacy_from(&version, compat)
    }

    /// One script made ready the way `install::prepare_script` does: the FO tokens resolved
    /// from the schema probe, then the SQL Server 2008 rewrite when needed.
    fn prepare(
        &self,
        source: &str,
        name: &str,
        body: &str,
        legacy: bool,
        timeout: Duration,
    ) -> Result<String, String> {
        let mut body = body.to_owned();
        if body.contains(FO_STATIC_PRED) {
            let fail = |e: &dyn std::fmt::Display| {
                format!("agent: probe FO schema for hash templating: {e}")
            };
            let rs = self
                .run(&Call::new(Q::Flags, source), timeout)
                .map_err(|e| fail(&e))?;
            let r = rs.rows().first().ok_or_else(|| fail(&"no row"))?;
            let g = |i: usize| r.get::<bool>(i).map_err(|e| fail(&e));
            body = substitute_fo_tokens(
                &body,
                FoProbe {
                    has_trn_group: g(0)?,
                    has_folio_balance: g(1)?,
                    has_is_hk_post: g(2)?,
                    has_tax_rate: g(3)?,
                },
            );
        }
        if legacy {
            body = crate::legacy::legacy_sql(name, &body)?;
        }
        Ok(body)
    }

    /// Installs `scripts` on `source` as one provisioning op (E4): the stub and the
    /// `ALTER` of every batch, in order, in one transaction, then the marker. `force` runs
    /// them even when the marker is current (self-heal of a dropped procedure).
    ///
    /// # Errors
    /// The registry mode is off, a probe or the install failed.
    pub(crate) fn provision(
        &self,
        source: &str,
        scripts: &[(&str, &str)],
        force: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        let Some(rp) = &self.registry else {
            return Err("agent: provisioning needs sql_mode registry".into());
        };
        let fam = Fam::of_source(source);
        let ctx = Ctx::background().with_timeout(timeout);
        if let Some(pool) = rp.prov.pools.get(fam.db()) {
            let mut conn = pool
                .get(&ctx)
                .map_err(|e| format!("agent: install collect SQL: {e}"))?;
            // The shared SA_ layer is dl-agent-smile-shared's own SQL; it goes first.
            dl_agent_smile_shared::install_into(&mut conn)?;
        }
        let legacy = self.needs_legacy(source, timeout)?;
        let mut parts = Vec::new();
        for (name, body) in scripts {
            let body = self.prepare(source, name, body, legacy, timeout)?;
            for (i, batch) in split_batches(&body).iter().enumerate() {
                match rewrite_create_or_alter(batch) {
                    Some((stub, alter)) => {
                        parts.push(ProvisionScript::new(&format!("{name}#{i}:stub"), &stub));
                        parts.push(ProvisionScript::new(&format!("{name}#{i}:alter"), &alter));
                    }
                    None => parts.push(ProvisionScript::new(&format!("{name}#{i}"), batch)),
                }
            }
        }
        let op_name = stmts::PROVISION
            .iter()
            .find(|(_, f)| *f == fam)
            .map(|(n, _)| *n)
            .expect("each database has a provisioning op");
        let op = ProvisionOp::new(op_name, fam.db(), stmts::marker_property(fam), parts)
            .map_err(|e| e.to_string())?;
        let applied = if force {
            rp.prov.apply_forced(&ctx, &op)
        } else {
            rp.prov.apply(&ctx, &op)
        };
        applied
            .map(|_| ())
            .map_err(|e| format!("agent: install collect SQL: {e}"))
    }

    /// Installs the whole collector set (`SCRIPTS` and the write-back procedure) on
    /// `source` unless its marker is current.
    ///
    /// # Errors
    /// As [`Sql::provision`].
    pub fn install_collector(&self, source: &str, timeout: Duration) -> Result<(), String> {
        let mut all: Vec<(&str, &str)> = SCRIPTS.to_vec();
        all.push(WRITEBACK_SCRIPT);
        self.provision(source, &all, false, timeout)
    }
}
