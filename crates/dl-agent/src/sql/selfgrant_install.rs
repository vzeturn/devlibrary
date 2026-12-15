//! The installer's SQL grant (RT-3438): the install itself lets the agent's service account
//! (LocalSystem, seen by SQL Server as `NT AUTHORITY\SYSTEM` or `<computer>$`) use every SMILE
//! database on the local instance, so nobody runs a grant script by hand.
//!
//! Same least-privilege grants and administrators as the running agent's self-grant
//! ([`super::selfgrant`]); idempotent (a second run reports `no_change`); a database that is not
//! on the instance is skipped; a failure is reported but never fails the install. The logins
//! `smile` and `smilepms` are never altered.

use std::path::Path;

use dl_json::Value;

use super::SQL_FILE;
use super::selfgrant::{
    Opener, Outcome, Request, Setting, Status, Want, build_default_password, candidates_with,
    repair,
};
use super::setup::{SMILE_DATABASES, service_login};

/// Grants the service login on every SMILE database of `server` (`.` or `.\\INSTANCE`);
/// `service` is the login SQL Server sees for the service.
pub fn grant_all(
    dir: &Path,
    server: &str,
    service: &str,
    opener: &dyn Opener,
    env: &dyn Fn(&str) -> Option<String>,
    build_password: &str,
) -> Vec<Outcome> {
    let doc = match crate::store::read_json(&dir.join(SQL_FILE)) {
        Ok(d) => d.unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    SMILE_DATABASES
        .iter()
        .map(|db| {
            let fallback = format!("Server={server};Database={db}")
                .parse::<dl_tds::Config>()
                .ok();
            let cands = candidates_with(&doc, db, service, env, build_password, fallback);
            repair(
                &Request {
                    db,
                    user: service,
                    number: None,
                    setting: Setting::Auto,
                    want: Want::from_config(&Value::Null),
                },
                &cands,
                opener,
            )
        })
        .collect()
}

/// One log line per database (never a password).
pub fn describe(o: &Outcome) -> String {
    match o.status {
        Status::Absent => format!("SQL grant: {} is not on this instance, skipped", o.db),
        Status::NoChange => format!("SQL grant: {} already allows {}", o.db, o.user),
        Status::Repaired => format!("SQL grant: {} now allows {}", o.db, o.user),
        Status::Off => format!("SQL grant: {} skipped (off)", o.db),
        Status::Failed => format!(
            "SQL grant: {} not changed for {}: {}",
            o.db,
            o.user,
            o.error
                .as_deref()
                .unwrap_or("no administrator login worked")
        ),
    }
}

/// The install step: grants and prints the result; never fails.
pub fn run_install(dir: &Path, server: &str) {
    let service = service_login(
        server,
        &std::env::var("COMPUTERNAME").unwrap_or_default(),
        &std::env::var("USERDOMAIN").unwrap_or_default(),
    );
    for o in grant_all(
        dir,
        server,
        &service,
        &super::selfgrant::Live,
        &|n| std::env::var(n).ok(),
        build_default_password(),
    ) {
        println!("{}", describe(&o));
    }
}

#[cfg(test)]
#[path = "selfgrant_install_tests.rs"]
mod tests;
