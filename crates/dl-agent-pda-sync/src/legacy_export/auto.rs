//! The agent's own migration of an old PDA Order IIS install (RT-1930, owner 05/12: "dl-agent
//! only needs to check whether the old IIS version of that project exists and migrate by itself").
//!
//! A loop looks at the machine's IIS applications. When exactly one of them is the legacy PDA web
//! app ([`offline::looks_like_pda`]) and nothing marks it migrated or held, it orders itself a
//! committing `legacy.export` with `take_offline`: the normal run, so the same gates apply (the
//! verified backup of [`super::backup`], then the cloud commit and count check). The old site is
//! only put in maintenance (`app_offline.htm`), never deleted, and it goes back online by itself
//! when the commit does not succeed; rollback = delete `app_offline.htm`.
//!
//! Marker files in `<data dir>/legacy-auto`: `done` (a commit succeeded, written by the run for any
//! trigger), `hold` (an operator or the hub says: not here), `attempts` (runs ordered so far).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dl_uuid::Uuid;

use super::handler::LegacyExportCommandHandler;
use super::offline::looks_like_pda;
use crate::contracts::wire::{CommandStatus, SyncCommand};
use crate::hosting::services::{LoopService, ServiceError};
use crate::reporting::Value;
use crate::util::ctx::Ctx;
use crate::util::stj;

/// Runs the agent orders itself before it stops trying; the operator re-arms by deleting `attempts`.
pub const MAX_ATTEMPTS: u32 = 3;
/// Time between looks at IIS.
pub const INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Wait before the first look: the agent finishes starting and enrols first.
pub const FIRST_DELAY: Duration = Duration::from_secs(90);

/// `<data dir>/legacy-auto`, beside the work folder.
pub fn auto_dir(work_dir: &Path) -> PathBuf {
    work_dir.parent().unwrap_or(work_dir).join("legacy-auto")
}

/// What one look decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoDecision {
    /// No legacy PDA app in IIS (or no IIS): nothing to migrate.
    NoLegacy,
    /// Several apps look like the legacy PDA app: not guessed, the operator names the site.
    Ambiguous(usize),
    /// An operator or the hub put a hold on this machine.
    Held,
    /// A commit already succeeded and its images are verified (or the site is gone).
    Done,
    /// A commit succeeded but the images are not all verified yet: the image step runs again (idempotent).
    ImagesPending {
        /// The physical path of the legacy site.
        site_root: String,
    },
    /// Tried `MAX_ATTEMPTS` times; waits for the operator.
    GaveUp,
    /// A legacy export is running now.
    Busy,
    /// Start a committing run for this site root.
    Start {
        /// The physical path of the legacy site.
        site_root: String,
    },
}

fn attempts(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join("attempts"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Pure but for the marker reads: what to do given the IIS physical paths.
pub fn decide(work_dir: &Path, paths: &[String], running: bool) -> AutoDecision {
    let dir = auto_dir(work_dir);
    if dir.join("hold").exists() {
        return AutoDecision::Held;
    }
    let mut found: Vec<&String> = paths
        .iter()
        .filter(|p| looks_like_pda(Path::new(p.as_str())))
        .collect();
    found.dedup();
    if dir.join("done").exists() {
        return match found.as_slice() {
            [one] if !dir.join("images_done").exists() && !running => AutoDecision::ImagesPending {
                site_root: (*one).clone(),
            },
            _ => AutoDecision::Done,
        };
    }
    match found.len() {
        0 => return AutoDecision::NoLegacy,
        1 => {}
        n => return AutoDecision::Ambiguous(n),
    }
    if running {
        return AutoDecision::Busy;
    }
    if attempts(&dir) >= MAX_ATTEMPTS {
        return AutoDecision::GaveUp;
    }
    AutoDecision::Start {
        site_root: found[0].clone(),
    }
}

/// Marks the machine migrated (a commit succeeded); read by [`decide`].
pub fn mark_done(work_dir: &Path) -> std::io::Result<()> {
    let dir = auto_dir(work_dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("done"), b"committed")
}

fn count_attempt(work_dir: &Path) -> std::io::Result<()> {
    let dir = auto_dir(work_dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("attempts"), (attempts(&dir) + 1).to_string())
}

/// The order the agent gives itself: the normal committing `legacy.export`, so the gates, the verified backup and the cloud's
/// import path are the ones of every other run (never a second upload path). `keep_tenant`: this agent belongs to a tenant that
/// already syncs (site_sync, ADR 0085/0099), whose menu, tables and staff stay on the hotel SQL Server (the agent's capture);
/// the cloud takes only what it owns (the PDA config of `pda.db`, the item photos) and keeps its tenant.
pub fn auto_payload(site_root: &str) -> String {
    format!(
        r#"{{"source":"auto","site_root":{},"allow_live":false,"commit":true,"prefer_legacy":false,"viet_qr_only":false,"take_offline":true,"keep_tenant":true,"reason":"auto migrate: old IIS found by the agent"}}"#,
        stj::quote(site_root)
    )
}

impl LegacyExportCommandHandler {
    /// Runs the image step again for a site whose commit succeeded (the first run stopped early or the cloud was not ready).
    fn finish_images(&self, site_root: &str, ctx: &Ctx) {
        let run_id = Uuid::new_v4().to_string();
        let events = super::events::RunEvents::new((self.env.events)(&run_id), &run_id);
        let inv = super::images::inventory(Path::new(site_root));
        super::image_step::run(
            self.env.images.as_ref(),
            &self.env.work_dir,
            &events,
            &self.log,
            &inv,
            ctx,
        );
    }

    /// One look: decides and, when it says start, orders the run through the normal handler.
    pub fn auto_tick(&self, ctx: &Ctx) -> AutoDecision {
        let paths = match self.env.site.physical_paths() {
            Ok(p) => p,
            Err(e) => {
                self.log.debug(
                    "legacy auto migrate: IIS could not be listed ({Why})",
                    &[Value::from(e)],
                );
                return AutoDecision::NoLegacy;
            }
        };
        let decision = decide(&self.env.work_dir, &paths, self.running().is_some());
        if let AutoDecision::ImagesPending { site_root } = &decision {
            self.finish_images(site_root, ctx);
            return decision;
        }
        let AutoDecision::Start { site_root } = &decision else {
            return decision;
        };
        if let Err(e) = count_attempt(&self.env.work_dir) {
            // Without the counter a failing run would repeat for ever: do not start.
            self.log.warn("legacy auto migrate: the attempt counter could not be written ({Kind}); not started", &[Value::from(format!("{:?}", e.kind()))]);
            return AutoDecision::Busy;
        }
        let Ok(payload) = stj::parse(&auto_payload(site_root)) else {
            return AutoDecision::Busy;
        };
        let cmd = SyncCommand {
            command_id: Uuid::new_v4(),
            type_: super::payload::LEGACY_EXPORT.to_owned(),
            aggregate_key: super::payload::AGGREGATE_KEY.to_owned(),
            expected_hash: None,
            payload,
            created_by: "agent:auto-migrate".to_owned(),
            expires_at_utc: None,
            contract_version: 1,
            aggregate_seq: None,
            idempotency_key: None,
            tenant_id: None,
        };
        match self.execute(&cmd, ctx) {
            Ok(r) if r.status == CommandStatus::Applied => {
                self.log.info("legacy auto migrate: run ordered", &[])
            }
            Ok(r) => self.log.warn(
                "legacy auto migrate: the run was refused ({Reason})",
                &[Value::from(r.reason.unwrap_or_default())],
            ),
            Err(_) => self
                .log
                .warn("legacy auto migrate: the run could not be ordered", &[]),
        }
        decision
    }
}

/// The loop that calls [`LegacyExportCommandHandler::auto_tick`].
pub struct AutoMigrateService {
    handler: Arc<LegacyExportCommandHandler>,
    enabled: bool,
}

impl AutoMigrateService {
    /// The loop over `handler`.
    pub fn new(handler: Arc<LegacyExportCommandHandler>, enabled: bool) -> AutoMigrateService {
        AutoMigrateService { handler, enabled }
    }
}

impl LoopService for AutoMigrateService {
    fn name(&self) -> &'static str {
        "LegacyAutoMigrate"
    }

    fn run_loop(&mut self, ctx: &Ctx) -> Result<(), ServiceError> {
        if !self.enabled {
            // The hub's LegacyAutoMigrate false (per-customer hold): nothing starts here until the module restarts with it on.
            self.handler.log.info(
                "legacy auto migrate is held by the hub setting LegacyAutoMigrate",
                &[],
            );
            ctx.wait_done();
            return Ok(());
        }
        if !ctx.sleep(FIRST_DELAY) {
            return Ok(());
        }
        loop {
            self.handler.auto_tick(ctx);
            if !ctx.sleep(INTERVAL) {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn the_self_order_is_the_normal_committing_export_that_keeps_the_tenant() {
        let raw = auto_payload(r"C:\inetpub\pda");
        assert!(stj::parse(&raw).is_ok());
        for needle in [
            r#""commit":true"#,
            r#""keep_tenant":true"#,
            r#""take_offline":true"#,
            r#""allow_live":false"#,
            r#""source":"auto""#,
        ] {
            assert!(raw.contains(needle), "{needle}");
        }
    }
}
