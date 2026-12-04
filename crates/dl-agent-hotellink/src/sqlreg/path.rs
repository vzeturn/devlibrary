//! The registry mode's executor (RT-2055 R4): the module's own pool lent to the dl-agent-ops
//! executor, and the transaction one repository call runs in.

use std::sync::Arc;
use std::time::Duration;

use dl_agent::sql::SqlPool;
use dl_agent_ops::ctx::Ctx;
use dl_agent_ops::db::{DbError, Pool, Pools};
use dl_agent_ops::exec::tx::{TxError, TxKind, TxOutcome, TxSpec};
use dl_agent_ops::exec::{Limits, SqlExecutor};
use dl_agent_ops::log::Logger;
use dl_agent_ops::ops::Manifest;

use super::table::FAMILY;
use super::{Db, WireLog, resolver, statements};
use crate::error::{Error, Kind, Result};

/// The whole repository call: the longest is an insert of a folio with a year of nightly rates.
const CALL_TIMEOUT: Duration = Duration::from_secs(300);

/// The executor over the module's own pool.
pub(crate) struct RegistryPath {
    exec: SqlExecutor,
}

/// What a transaction error means to the module: a database that cannot be reached is
/// `PmsDown` (the breaker's business), a server error keeps what the driver says, and a
/// refusal of the registry is a plain error that names itself.
pub(crate) fn tx_error(e: TxError) -> Error {
    match e {
        TxError::Db(DbError::Tds(e)) => Error::from(e),
        TxError::Db(DbError::Unavailable(m)) => Error::new(Kind::PmsDown, m),
        TxError::Db(DbError::Done(d)) => Error::new(Kind::PmsDown, d.to_string()),
        TxError::NoConnection(m) => Error::new(Kind::PmsDown, m),
        other => Error::other(format!("registry: {other}")),
    }
}

impl RegistryPath {
    /// The executor over `pool`: the module keeps its login and its transport ladder, the
    /// executor only borrows sessions.
    ///
    /// # Errors
    /// The embedded op manifest does not load.
    pub(crate) fn new(pool: &Arc<SqlPool>) -> std::result::Result<RegistryPath, String> {
        let manifest = Manifest::load().map_err(|e| format!("agent: op manifest: {e}"))?;
        let mut dbs = Pools::new();
        dbs.insert(
            FAMILY.to_owned(),
            Arc::new(Pool::shared(FAMILY, Arc::clone(pool))),
        );
        Ok(RegistryPath {
            exec: SqlExecutor {
                manifest: Arc::new(manifest),
                dbs,
                limits: Limits::default(),
                log: Logger::discard(),
            },
        })
    }

    /// Runs `f` as one transaction. `atomic` (a repository call that was one transaction in
    /// legacy) rolls everything back when `f` fails; otherwise (a call of auto-committed
    /// statements) what `f` did before it failed is kept, as in legacy. What `f` returns is what
    /// the caller gets: a failed commit is an error only when `f` succeeded.
    pub(crate) fn run<T>(
        &self,
        atomic: bool,
        wire: Option<&WireLog>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T>,
    ) -> Result<T> {
        let res = resolver();
        let ids = res.ids();
        let mut spec = TxSpec::new("hotellink.call", FAMILY, TxKind::Write, &ids);
        spec.timeout = CALL_TIMEOUT;
        spec.lock_timeout_ms = 600_000;
        let mut slot: Option<Result<T>> = None;
        let ran = self
            .exec
            .tx(&Ctx::background(), statements(), &spec, None, |tx| {
                // Legacy waited for locks (SQL Server's own default); so does this.
                tx.set_lock_timeout(-1)?;
                let mut db = Db::gate(tx, wire);
                let out = f(&mut db);
                let stop = atomic && out.is_err();
                slot = Some(out);
                if stop {
                    Err(TxError::Abort("the call ends without a commit".into()))
                } else {
                    Ok(())
                }
            });
        match (slot, ran) {
            (Some(Ok(v)), Ok(TxOutcome::Done(()))) => Ok(v),
            // The module's own answer stands, whatever the transaction did afterwards.
            (Some(Err(e)), _) => Err(e),
            (Some(Ok(_)), Err(e)) | (None, Err(e)) => Err(tx_error(e)),
            (_, Ok(_)) => Err(Error::other(
                "registry: the executor ended without running the call",
            )),
        }
    }
}
