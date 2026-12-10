//! The registry mode's executor (RT-2017 R5): one pool per SMILE family, every pool opening
//! sessions of the store's own `pda_sync` login (the module's connection settings), and one read
//! transaction per statement. A legacy read sends its statements one by one with no
//! transaction, so a rolled-back read transaction per statement keeps what each one sees.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use dl_agent_ops::ctx::Ctx as OpsCtx;
use dl_agent_ops::db::{Connector, DbError, Pool, Pools};
use dl_agent_ops::exec::tx::{TxError, TxKind, TxOutcome, TxSpec};
use dl_agent_ops::exec::{Limits, SqlExecutor};
use dl_agent_ops::log::Logger;
use dl_agent_ops::ops::Manifest;
use dl_tds::{Config, Param, Results};

use super::super::error::{CommandError, Result};
use super::super::sql::COMMAND_TIMEOUT;
use super::super::sql_store::ConfigSource;
use super::table::FAMILIES;
use super::{Key, Names, WireCall, WireLog, resolver, statements};
use crate::util::ctx::Ctx;

/// Sessions a family's pool keeps open at most: one per command worker is the legacy bound of
/// the store pool; reads are short, so a few suffice.
const MAX_OPEN: usize = 4;

/// The time a registry read may spend on top of its statement timeout to wait for a pooled
/// session or open a new one (the legacy timeout covers the statement only; the connection's own
/// connect timeout is 15 s), so a cold call does not time out only in registry mode.
const SESSION_HEADROOM: Duration = Duration::from_secs(15);

/// The executor over the store's login.
pub(crate) struct RegistryPath {
    exec: SqlExecutor,
}

/// What a transaction error means to the command units: a server error keeps what the driver
/// says (its number survives for the permission and missing-object checks), a cancelled context
/// is a cancellation, a session that cannot be opened is a connection error, and a refusal of
/// the registry names itself.
pub(crate) fn to_command(e: TxError, messages: Vec<dl_tds::Message>) -> CommandError {
    match e {
        TxError::Db(DbError::Tds(e)) => CommandError::Sql(e, messages),
        TxError::Db(DbError::Done(_)) => CommandError::Cancelled,
        TxError::Db(DbError::Unavailable(m)) | TxError::NoConnection(m) => {
            CommandError::from(dl_tds::Error::Io(io::Error::other(m)))
        }
        other => CommandError::invalid(format!("registry: {other}")),
    }
}

fn io_error(e: &CommandError) -> dl_tds::Error {
    dl_tds::Error::Io(io::Error::other(e.to_string()))
}

impl RegistryPath {
    /// The executor over sessions opened with `config` (read again for every new session, as
    /// the legacy store does).
    ///
    /// # Errors
    /// The embedded op manifest does not load, or the connection settings cannot be read.
    pub(crate) fn new(config: &ConfigSource) -> Result<RegistryPath> {
        let manifest = Manifest::load()
            .map_err(|e| CommandError::invalid(format!("registry: op manifest: {e}")))?;
        let cfg = config()?;
        let source = Arc::clone(config);
        let connector: Connector = Arc::new(move |asked: &Config| {
            let fresh = source().map_err(|e| io_error(&e))?;
            let mut c =
                crate::config::sql::connect(&fresh.with_connect_timeout(asked.connect_timeout()))?;
            c.set_timeout(Some(COMMAND_TIMEOUT))?;
            Ok(c)
        });
        let mut dbs = Pools::new();
        for family in FAMILIES {
            dbs.insert(
                family.to_owned(),
                Arc::new(Pool::with_connector(
                    family,
                    cfg.clone(),
                    MAX_OPEN,
                    Arc::clone(&connector),
                )),
            );
        }
        Ok(RegistryPath {
            exec: SqlExecutor {
                manifest: Arc::new(manifest),
                dbs,
                limits: Limits::default(),
                log: Logger::discard(),
            },
        })
    }

    /// Runs the registered statement `key` as `text` with `params` in its own read transaction on
    /// the pool of its family; `names` are the database names the text carries. `wire` records the
    /// statement once it has gone to the server (a refusal sends and records nothing).
    ///
    /// # Errors
    /// The registry refused the text or a parameter, or the database failed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn read(
        &self,
        key: &Key,
        names: &Names,
        text: &str,
        params: &[Param],
        timeout: Duration,
        wire: Option<&WireLog>,
        ctx: &Ctx,
    ) -> Result<Results> {
        let st = resolver().stmt(key).ok_or_else(|| {
            CommandError::invalid(format!("registry: {} is not registered", key.0))
        })?;
        let ids = [key.0.as_str()];
        let mut spec = TxSpec::new(&key.0, &st.family, TxKind::Read, &ids);
        spec.timeout = timeout + SESSION_HEADROOM;
        let base = match ctx.remaining() {
            Some(left) => OpsCtx::background().with_timeout(left),
            None => OpsCtx::background(),
        };
        let mut messages = Vec::new();
        let out = self
            .exec
            .tx(&base, statements(), &spec, None, |tx| {
                // Legacy waits for locks until the statement times out; so does this.
                tx.set_lock_timeout(-1)?;
                for (ph, name) in names {
                    tx.set_db_name(ph, name);
                }
                tx.take_messages();
                let r = tx.stmt_checked(&key.0, key.1.as_deref(), text, params);
                if matches!(&r, Ok(_) | Err(TxError::Db(_)))
                    && let Some(log) = wire
                {
                    super::push(log, WireCall::of(text, params));
                }
                if r.is_err() {
                    messages = tx.take_messages();
                }
                r
            })
            .map_err(|e| to_command(e, std::mem::take(&mut messages)))?;
        match out {
            TxOutcome::Done(r) => Ok(r),
            _ => Err(CommandError::invalid(
                "registry: a read transaction has no replay",
            )),
        }
    }
}
