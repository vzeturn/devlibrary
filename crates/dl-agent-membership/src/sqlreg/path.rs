//! The registry mode's own pool and executor (RT-2055 R3): a pool of one session over the
//! module's connection settings, and the executor that runs a module session as one
//! transaction on it.

use std::sync::Arc;
use std::time::Duration;

use dl_agent_ops::ctx::Ctx;
use dl_agent_ops::db::{Connector, Pool, Pools};
use dl_agent_ops::exec::tx::{TxError, TxKind, TxOutcome, TxSpec};
use dl_agent_ops::exec::{Limits, SqlExecutor};
use dl_agent_ops::log::Logger;
use dl_agent_ops::ops::Manifest;
use dl_tds::{Client, Config};

use super::table::FAMILY;
use super::{Db, WireLog, resolver, statements, to_tds};
use crate::smile::SmileError;

/// One session's shape.
pub(crate) struct Opts {
    /// A write commits, a read rolls back.
    pub kind: TxKind,
    /// The command timeout of the source; the whole session may take a few of them.
    pub command_timeout: Duration,
    /// `SET LOCK_TIMEOUT` of the session; `None` waits (the default of a writer).
    pub lock_timeout_ms: Option<i32>,
}

/// The executor over a pool of the module's own sessions.
pub(crate) struct RegistryPath {
    exec: SqlExecutor,
}

impl RegistryPath {
    /// A pool of one session for `cfg`, opened the way the module opens it (the shared SA_
    /// read layer is made sure of on every new session).
    ///
    /// # Errors
    /// The embedded op manifest does not load.
    pub(crate) fn new(cfg: &Config) -> Result<RegistryPath, String> {
        let manifest = Manifest::load().map_err(|e| format!("agent: op manifest: {e}"))?;
        let connector: Connector = Arc::new(|cfg: &Config| {
            let mut client = Client::connect(cfg)?;
            if let Err(e) = dl_agent_smile_shared::ensure_installed(&mut client) {
                crate::log::warn(
                    "shared SA_ read layer is missing and this login cannot install it; earn queries will fail until it is installed",
                    &[("error", crate::log::V::S(&e))],
                );
            }
            Ok(client)
        });
        let mut dbs = Pools::new();
        dbs.insert(
            FAMILY.to_owned(),
            Arc::new(Pool::with_connector(FAMILY, cfg.clone(), 1, connector)),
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

    /// Runs `f` as one transaction. What `f` returns is what the caller gets, whatever the
    /// transaction did afterwards: an error or a `ROLLBACK` of the module rolls it back (the
    /// module's answer is kept), a failed commit is an error.
    pub(crate) fn run<T, E: From<SmileError>>(
        &self,
        o: &Opts,
        wire: Option<&WireLog>,
        f: impl FnOnce(&mut Db<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let res = resolver();
        let ids = res.ids();
        let mut spec = TxSpec::new("membership.session", FAMILY, o.kind, &ids);
        spec.timeout = o
            .command_timeout
            .saturating_mul(4)
            .min(Duration::from_secs(600));
        spec.lock_timeout_ms = o
            .lock_timeout_ms
            .and_then(|ms| u32::try_from(ms).ok())
            .filter(|ms| *ms > 0)
            .unwrap_or(600_000);
        let wait = o.lock_timeout_ms.is_none();
        let mut slot: Option<Result<T, E>> = None;
        let ran = self
            .exec
            .tx(&Ctx::background(), statements(), &spec, None, |tx| {
                if wait {
                    tx.set_lock_timeout(-1)?;
                }
                let mut db = Db::gate(tx, wire);
                let out = f(&mut db);
                let stop = db.aborted() || out.is_err();
                slot = Some(out);
                if stop {
                    Err(TxError::Abort("the session ends without a commit".into()))
                } else {
                    Ok(())
                }
            });
        match (slot, ran) {
            (Some(Ok(v)), Ok(TxOutcome::Done(()))) => Ok(v),
            // The module asked for the rollback: its answer stands.
            (Some(Ok(v)), Err(TxError::Abort(_))) => Ok(v),
            (Some(Err(e)), _) => Err(e),
            (_, Err(e)) => Err(E::from(SmileError::from_tds(&to_tds(e)))),
            (_, Ok(_)) => Err(E::from(SmileError::Unavailable(
                "registry executor ended without running the session".into(),
            ))),
        }
    }

    /// Pings the database on a session of the pool.
    ///
    /// # Errors
    /// No session, or the ping failed.
    pub(crate) fn ping(&self, timeout: Duration) -> Result<(), dl_tds::Error> {
        let ctx = Ctx::background().with_timeout(timeout);
        let pool = self
            .exec
            .dbs
            .get(FAMILY)
            .ok_or_else(|| dl_tds::Error::Io(std::io::Error::other("registry: no pool")))?;
        let mut conn = pool.get(&ctx).map_err(|e| to_tds(TxError::Db(e)))?;
        conn.set_timeout(Some(timeout))?;
        conn.ping()
    }
}
