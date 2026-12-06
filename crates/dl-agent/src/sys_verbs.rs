//! The RT cutover verbs of the `sys` module (RT-2172): `site.survey`, `sql.backup`,
//! `iis.maintenance` and `module.logs_tail`. Each runs on its own thread (a backup takes minutes,
//! a survey starts PowerShell) and one at a time per verb; `module.logs_tail` is a quick read.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dl_json::Value;

use crate::command::Command;
use crate::report::Severity;
use crate::supervisor::ModuleContext;

/// The verbs this file answers.
pub const KINDS: &[&str] = &[
    crate::site_survey::KIND,
    crate::sql_backup::KIND,
    crate::sql_restore_test::KIND,
    crate::iis_maint::KIND,
    crate::logs_tail::KIND,
];

/// The busy flags, one per slow verb.
#[derive(Debug, Default)]
pub struct VerbBusy {
    survey: Arc<AtomicBool>,
    backup: Arc<AtomicBool>,
    restore_test: Arc<AtomicBool>,
    maintenance: Arc<AtomicBool>,
}

struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn spawn(
    ctx: &ModuleContext,
    cmd: Command,
    flag: &Arc<AtomicBool>,
    what: &str,
    job: impl FnOnce(&ModuleContext, &Value) -> (bool, String) + Send + 'static,
) {
    if flag.swap(true, Ordering::SeqCst) {
        ctx.complete(&cmd.id, false, &format!("sys: {what} is already running"));
        return;
    }
    let id = cmd.id.clone();
    let (worker, busy) = (ctx.clone(), Busy(flag.clone()));
    let spawned = std::thread::Builder::new()
        .name(what.replace(' ', "-"))
        .spawn(move || {
            let _busy = busy;
            let (ok, out) = job(&worker, &cmd.args);
            worker.complete(&cmd.id, ok, &out);
        });
    if let Err(e) = spawned {
        flag.store(false, Ordering::SeqCst);
        ctx.complete(&id, false, &format!("sys: cannot start {what}: {e}"));
    }
}

/// The POS database pool: `SMILE_POS`, else the first declared database.
fn pos_pool(ctx: &ModuleContext) -> Option<Arc<crate::sql::SqlPool>> {
    ctx.sql(crate::iis_maint_queries::GUARD_DATABASE)
        .ok()
        .or_else(|| ctx.sql_databases().first().and_then(|n| ctx.sql(n).ok()))
}

/// A connection pool of this job's own, built afresh from `sql.json`: the database `want`, else SMILE_POS,
/// else the first declared one. It shares no session with the pools the modules use.
fn private_pool(ctx: &ModuleContext, want: &str) -> Option<Arc<crate::sql::SqlPool>> {
    let own = match crate::sql::SqlPools::load(ctx.agent_data_dir()) {
        Ok(p) => p,
        Err(e) => {
            dl_log::warn!("sql.backup: sql.json unreadable"; error = %e);
            return None;
        }
    };
    own.get(want)
        .or_else(|_| own.get(crate::iis_maint_queries::GUARD_DATABASE))
        .or_else(|e| match own.names().first() {
            Some(n) => own.get(n),
            None => Err(e),
        })
        .ok()
}

/// The guard's database: `SMILE_POS` only. Any other database would read the wrong checks, so a site
/// without it gets `GUARD_UNREADABLE`.
fn guard_pool(ctx: &ModuleContext) -> Option<Arc<crate::sql::SqlPool>> {
    ctx.sql(crate::iis_maint_queries::GUARD_DATABASE).ok()
}

/// Runs `cmd` when it is one of [`KINDS`].
pub fn run(ctx: &ModuleContext, cmd: Command, busy: &VerbBusy) {
    match cmd.kind.as_str() {
        crate::site_survey::KIND => spawn(ctx, cmd, &busy.survey, "a site survey", |c, _| {
            let host = crate::site_survey::SystemSurvey { pos: pos_pool(c) };
            (true, crate::site_survey::answer(&host).to_string())
        }),
        crate::sql_backup::KIND => spawn(ctx, cmd, &busy.backup, "a backup", |c, args| {
            let req = args.get("database").and_then(Value::as_str).unwrap_or("");
            // A backup holds its session for minutes: it gets its own connection (pools built afresh from
            // sql.json, closed when this job ends), never one of the pool pda-sync and the other modules
            // share. The login is the database named by the call when declared, else SMILE_POS, else the
            // first declared one.
            let Some(pool) = private_pool(c, req) else {
                return crate::sql_backup::handle_no_sql();
            };
            let ran = pool.with(|conn| {
                use crate::sql::pool::Connection;
                conn.set_query_timeout(Some(crate::sql_backup::STATEMENT_TIMEOUT))?;
                let out = crate::sql_backup::handle(args, conn, &crate::sql_backup::SystemHost);
                // This session is private and dropped with the pools; restore the limit anyway.
                conn.set_query_timeout(Some(Duration::from_secs(30)))?;
                Ok(out)
            });
            ran.unwrap_or_else(|e| {
                dl_log::warn!("sql.backup: no SQL session"; error = %e);
                crate::sql_backup::handle_no_sql()
            })
        }),
        crate::sql_restore_test::KIND => {
            spawn(ctx, cmd, &busy.restore_test, "a restore test", |c, args| {
                let req = args.get("database").and_then(Value::as_str).unwrap_or("");
                let Some(pool) = private_pool(c, req) else {
                    return crate::sql_restore_test::handle_no_sql();
                };
                let ran = pool.with(|conn| {
                    use crate::sql::pool::Connection;
                    conn.set_query_timeout(Some(crate::sql_backup::STATEMENT_TIMEOUT))?;
                    let out =
                        crate::sql_restore_test::handle(args, conn, &crate::sql_backup::SystemHost);
                    conn.set_query_timeout(Some(Duration::from_secs(30)))?;
                    Ok(out)
                });
                ran.unwrap_or_else(|e| {
                    dl_log::warn!("sql.restore_test: no SQL session"; error = %e);
                    crate::sql_restore_test::handle_no_sql()
                })
            })
        }
        crate::iis_maint::KIND => spawn(
            ctx,
            cmd,
            &busy.maintenance,
            "a maintenance switch",
            |c, args| {
                let Some(pool) = guard_pool(c) else {
                    let v = dl_json::json!({"verb": crate::iis_maint::KIND, "state": "refused", "changed": false, "code": "GUARD_UNREADABLE"});
                    return (false, v.to_string());
                };
                let guard = crate::iis_maint::PoolGuard(pool);
                crate::iis_maint::handle(
                    args,
                    &crate::iis_maint::SystemIisControl,
                    &guard,
                    &|action, detail| {
                        dl_log::info!("iis.maintenance"; action = action, detail = detail);
                        let mut context = dl_json::Map::new();
                        context.insert("action", action);
                        c.report(Severity::Info, "iis_maintenance", detail, context);
                    },
                )
            },
        ),
        crate::logs_tail::KIND => {
            let (ok, out) = crate::logs_tail::handle(&cmd.args, ctx.agent_data_dir());
            ctx.complete(&cmd.id, ok, &out);
        }
        other => ctx.complete(&cmd.id, false, &format!("sys: unknown command {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testdir::TestDir;

    fn doc(names: &[&str]) -> Value {
        let mut dbs = dl_json::Map::new();
        for n in names {
            dbs.insert(
                *n,
                dl_json::json!({"connection": format!("Server=.;Database={n};User Id=smile;Password=pw")}),
            );
        }
        dl_json::json!({"databases": Value::Object(dbs)})
    }

    fn ctx(dir: &TestDir, names: &[&str]) -> ModuleContext {
        std::fs::write(dir.0.join("sql.json"), doc(names).to_string()).unwrap();
        let pools = crate::sql::SqlPools::from_json(&doc(names)).unwrap();
        ModuleContext::standalone("sys", Value::Null, dir.0.clone()).with_sql(pools)
    }

    #[test]
    fn the_maintenance_guard_never_falls_back_to_another_database() {
        let d = TestDir::new("verbs-guard");
        assert!(guard_pool(&ctx(&d, &["SMILE_FO", "SMILE_BO"])).is_none());
        assert!(guard_pool(&ctx(&d, &["SMILE_FO", "SMILE_POS"])).is_some());
    }

    #[test]
    fn a_backup_gets_its_own_pool_not_the_shared_one() {
        let d = TestDir::new("verbs-backup-pool");
        let c = ctx(&d, &["SMILE_POS"]);
        let shared = c.sql("SMILE_POS").unwrap();
        let own = private_pool(&c, "SMILE_POS").unwrap();
        assert!(!Arc::ptr_eq(&shared, &own));
        // The named database, else SMILE_POS, else the first declared.
        assert_eq!(private_pool(&c, "NOPE").unwrap().name(), "SMILE_POS");
        let d2 = TestDir::new("verbs-backup-pool2");
        let c2 = ctx(&d2, &["SMILE_FO"]);
        assert_eq!(private_pool(&c2, "NOPE").unwrap().name(), "SMILE_FO");
        assert_eq!(private_pool(&c2, "SMILE_FO").unwrap().name(), "SMILE_FO");
    }
}
