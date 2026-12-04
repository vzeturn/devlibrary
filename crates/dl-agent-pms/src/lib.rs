//! SMILE PMS site agent as a dl-agent module (`modules.pms-site`).
//!
//! The outbound-only bridge between a site's SMILE databases (SMILE_FO, SMILE_POS,
//! SMILE_BO) and SMILE PMS cloud, on the SMILE-only contract (SMILE-PMS ADR 2026-11-19):
//! ops run vendor procedures on the database the op frame names, MM_PMS lives in the cloud,
//! nothing is created on a customer database and replays are answered from a local
//! journal in the state directory. It keeps the agent's identity and state where
//! `SmilePmsAgent` left them (config file, state directory, `agent.key`, `identity.json`,
//! `databases.json`), so a site switches over without enrolling again. dl-agent owns the
//! service, self-update, log files and the shared SQL settings (`sql.json`).
//!
//! Register it with [`pms_site_module`]; it runs only where the remote config sets
//! `modules.pms-site.enabled = true`. The `pms-enroll` sub-command is [`pms_enroll_tool`];
//! [`pms_migrate_tool`] is the retired `pms-migrate`.

pub mod acl;
pub mod agent;
pub mod config;
pub mod conn;
pub mod enroll;
pub mod keystore;
pub mod legacy_sql;
pub mod module;
pub mod tools;

// The ops engine lives in dl-agent-ops (RT-2055 R1); every old path keeps resolving here.
pub use dl_agent_ops::{
    attrs, ctx, db, exec, journal, json, log, minire, ops, pat, registry, sha256_hex, telemetry,
    wire,
};

pub use module::selftest::pms_site_selftest;
pub use module::{PmsSiteModule, pms_site_module};
pub use tools::{pms_enroll_tool, pms_migrate_tool};
