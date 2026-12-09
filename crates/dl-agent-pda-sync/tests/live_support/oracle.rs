//! Shared set-up of the parity-oracle live tests (RT-2195, ADR 0244): two restored copies of
//! the fixture database, one snapshot of a copy, one delivery through the production
//! executor on a copy.

use std::sync::Arc;

use dl_agent_pda_sync::commands::{ConfigSource, SiteCommandExecutor, SqlSiteCommandStore};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::wire::{SyncCommand, SyncCommandResult};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_parity_oracle::snapshot;
use dl_tds::Param;

/// Copies of the fixture database, dropped at the end (before the fixture drops its login).
pub struct Clones {
    admin: dl_tds::Config,
    names: Vec<String>,
}

impl Clones {
    /// Backs `source` up once and restores it as each of `names`, next to its own files.
    pub fn of(admin: &dl_tds::Config, source: &str, names: &[String]) -> Clones {
        let mut c = dl_tds::Client::connect(admin).unwrap();
        let files = c
            .query(
                "SELECT name, physical_name, type FROM sys.master_files WHERE database_id = DB_ID(@d) ORDER BY file_id",
                &[Param::new("d", source.to_owned())],
            )
            .unwrap();
        let files: Vec<(String, String, u8)> = files
            .rows()
            .iter()
            .map(|r| (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()))
            .collect();
        let first = &files[0].1;
        let cut = first.rfind(['/', '\\']).map_or(0, |i| i + 1);
        let dir = &first[..cut];
        let bak = format!("{dir}{source}_oracle.bak");
        c.batch(&format!(
            "BACKUP DATABASE [{source}] TO DISK = N'{bak}' WITH COPY_ONLY, INIT, FORMAT;"
        ))
        .unwrap();
        let clones = Clones {
            admin: admin.clone(),
            names: names.to_vec(),
        };
        for name in names {
            let moves: Vec<String> = files
                .iter()
                .map(|(logical, _, ty)| {
                    let ext = if *ty == 1 { "ldf" } else { "mdf" };
                    format!("MOVE N'{logical}' TO N'{dir}{name}_{logical}.{ext}'")
                })
                .collect();
            c.batch(&format!(
                "RESTORE DATABASE [{name}] FROM DISK = N'{bak}' WITH {}, RECOVERY;",
                moves.join(", ")
            ))
            .unwrap();
        }
        c.close();
        clones
    }
}

impl Drop for Clones {
    fn drop(&mut self) {
        let Ok(mut c) = dl_tds::Client::connect(&self.admin) else {
            eprintln!("cleanup of the oracle clones failed: no connection");
            return;
        };
        for db in &self.names {
            let sql = format!(
                "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]; END;"
            );
            if let Err(e) = c.batch(&sql) {
                eprintln!("cleanup of {db} failed: {e}");
            }
        }
        c.close();
    }
}

/// One delivery on the database `cfg` names, as `pda_sync`; the result whatever its status.
pub fn deliver(cfg: &dl_tds::Config, c: &SyncCommand) -> SyncCommandResult {
    let cfg = cfg.clone();
    let config: ConfigSource = Arc::new(move || Ok(cfg.clone()));
    SiteCommandExecutor::new(
        Arc::new(SqlSiteCommandStore::new(config)),
        SystemClock::shared(),
        &Logger::none(),
    )
    .execute(c, &Ctx::background())
    .unwrap_or_else(|e| panic!("{}: {e}", c.type_))
}

/// Snapshot of `db`, written to `dir` and read back (what the CLI compares).
pub fn snap(admin: &dl_tds::Config, db: &str, dir: &std::path::Path) -> dl_parity_oracle::Snapshot {
    let s = snapshot::take(&admin.clone().with_database(db), None).unwrap();
    snapshot::write(&s, dir).unwrap();
    snapshot::load(dir).unwrap()
}
