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
    crate::iis_maint::KIND,
    crate::logs_tail::KIND,
];

/// The busy flags, one per slow verb.
#[derive(Debug, Default)]
pub struct VerbBusy {
    survey: Arc<AtomicBool>,
    backup: Arc<AtomicBool>,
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

/// Runs `cmd` when it is one of [`KINDS`].
pub fn run(ctx: &ModuleContext, cmd: Command, busy: &VerbBusy) {
    match cmd.kind.as_str() {
        crate::site_survey::KIND => spawn(ctx, cmd, &busy.survey, "a site survey", |c, _| {
            let host = crate::site_survey::SystemSurvey { pos: pos_pool(c) };
            (true, crate::site_survey::answer(&host).to_string())
        }),
        crate::sql_backup::KIND => spawn(ctx, cmd, &busy.backup, "a backup", |c, args| {
            let req = args.get("database").and_then(Value::as_str).unwrap_or("");
            // The database named by the call when the site declares it, else any declared login.
            let Some(pool) = c.sql(req).ok().or_else(|| pos_pool(c)) else {
                return crate::sql_backup::handle_no_sql();
            };
            let ran = pool.with(|conn| {
                use crate::sql::pool::Connection;
                conn.set_query_timeout(Some(crate::sql_backup::STATEMENT_TIMEOUT))?;
                let out = crate::sql_backup::handle(args, conn, &crate::sql_backup::SystemHost);
                // The pool resets nothing itself: put the usual limit back.
                conn.set_query_timeout(Some(Duration::from_secs(30)))?;
                Ok(out)
            });
            ran.unwrap_or_else(|e| {
                dl_log::warn!("sql.backup: no SQL session"; error = %e);
                crate::sql_backup::handle_no_sql()
            })
        }),
        crate::iis_maint::KIND => spawn(
            ctx,
            cmd,
            &busy.maintenance,
            "a maintenance switch",
            |c, args| {
                let Some(pool) = pos_pool(c) else {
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
