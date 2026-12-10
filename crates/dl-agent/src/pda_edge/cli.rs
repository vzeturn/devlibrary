//! `dl-agent pda-edge <install|status|upgrade|rollback>`: the PDA Order site edge (RT-2352 S4).

use std::path::{Path, PathBuf};

use dl_cli::{Arg, Command, Matches};

use super::install::{self, Inputs};
use super::manifest::Manifest;
use super::real::{Host, HttpHealth, RealDb, RealTools};
use super::secrets::{self, DpapiSealer};
use super::services::Scm;
use super::{EdgeError, Layout, code, status, upgrade};
use crate::cli::EXIT_CONFIG;
use crate::cli_install::EXIT_FAILED;

/// The sub-command name.
pub const COMMAND: &str = "pda-edge";

/// The `pda-edge` grammar; `data` is the shared `--data` option.
pub fn grammar(data: Arg) -> Command {
    Command::new(COMMAND)
        .about(
            "Installs and keeps the PDA Order edge (pinned runtime and Postgres, sealed secrets)",
        )
        .subcommand_required()
        .subcommand(
            Command::new("install")
                .about("Preflight, install the pinned runtime and Postgres, create both services")
                .arg(
                    Arg::option("runtime-zip")
                        .required()
                        .help("ASP.NET Core runtime zip"),
                )
                .arg(
                    Arg::option("postgres-zip")
                        .required()
                        .help("PostgreSQL binaries zip"),
                )
                .arg(
                    Arg::option("artifact")
                        .required()
                        .help("Unpacked release folder"),
                )
                .arg(Arg::option("manifest").help("Pins file overriding the embedded one"))
                .arg(data.clone()),
        )
        .subcommand(
            Command::new("status")
                .about("Prints both services' states, the release hash and the pinned versions")
                .arg(data.clone()),
        )
        .subcommand(
            Command::new("upgrade")
                .about("Backs up, swaps the release, migrates; rolls back when it is not healthy")
                .arg(
                    Arg::option("artifact")
                        .required()
                        .help("Unpacked release folder"),
                )
                .arg(data.clone()),
        )
        .subcommand(
            Command::new("rollback")
                .about("Goes back to the previous release and the last backup")
                .arg(data),
        )
}

fn fail(service: &str, e: &EdgeError) -> i32 {
    eprintln!("{service}: pda-edge failed: {e}");
    eprintln!("Next: {}", next_step(e));
    if e.code == code::NOT_INSTALLED {
        EXIT_CONFIG
    } else {
        EXIT_FAILED
    }
}

fn next_step(e: &EdgeError) -> &'static str {
    match e.code {
        code::PORT_443_BUSY => "stop the program that owns port 443, then run install again",
        code::HOST_TOO_SMALL => "use a machine with 4 GB RAM and 20 GB free disk",
        code::OS_UNSUPPORTED => "use Windows 10 1607 / Server 2016 or later",
        code::PIN_UNSET | code::HASH_MISMATCH => {
            "check the pinned file and its SHA-256 in the manifest"
        }
        code::NOT_INSTALLED => "run pda-edge install first",
        code::UPGRADE_ROLLED_BACK => {
            "the previous release is running again; fix the new release and retry"
        }
        code::ROLLBACK_FAILED => "restore by hand from the backups folder and call support",
        _ => "read the message above, fix the cause and run the command again",
    }
}

fn manifest_for(m: &Matches) -> Result<Manifest, EdgeError> {
    match m.value("manifest") {
        None => Manifest::embedded(),
        Some(p) => {
            let t = std::fs::read_to_string(p)
                .map_err(|e| super::io_err(code::INSTALL_FAILED, "read manifest", e))?;
            Manifest::parse(&t)
        }
    }
}

fn run(dir: &Path, name: &str, m: &Matches) -> Result<(), EdgeError> {
    let layout = Layout::new(dir);
    let svc = Scm;
    let sealer = DpapiSealer;
    let host = Host;
    let path = |k: &str| m.value(k).map(PathBuf::from).unwrap_or_default();
    match name {
        "install" => {
            // The first migration needs the migration password, which install creates: it
            // runs through a database that opens the sealed file when it is first used.
            let db = LazyDb {
                layout: &layout,
                sealer: &sealer,
            };
            let env = install::Env {
                layout: &layout,
                data: dir,
                svc: &svc,
                sealer: &sealer,
                tools: &RealTools,
                db: &db,
                port: &host,
                host: &host,
                os: &host,
            };
            let inp = Inputs {
                runtime_zip: path("runtime-zip"),
                postgres_zip: path("postgres-zip"),
                artifact: path("artifact"),
                manifest: manifest_for(m)?,
            };
            install::install(&env, &inp)?;
            println!("pda-edge installed");
            Ok(())
        }
        "status" => {
            let v = status::status(&layout, &svc)?;
            println!("{}", dl_json::to_string_pretty(&v));
            Ok(())
        }
        "upgrade" => {
            let db = LazyDb {
                layout: &layout,
                sealer: &sealer,
            };
            let env = upgrade::Env {
                layout: &layout,
                svc: &svc,
                db: &db,
                health: &HttpHealth,
            };
            let hash = upgrade::upgrade(&env, &path("artifact"))?;
            println!("pda-edge upgraded to {hash}");
            Ok(())
        }
        _ => {
            let db = LazyDb {
                layout: &layout,
                sealer: &sealer,
            };
            let env = upgrade::Env {
                layout: &layout,
                svc: &svc,
                db: &db,
                health: &HttpHealth,
            };
            upgrade::rollback(&env)?;
            println!("pda-edge rolled back");
            Ok(())
        }
    }
}

/// A database that opens the sealed migration password when a tool first needs it.
struct LazyDb<'a> {
    layout: &'a Layout,
    sealer: &'a DpapiSealer,
}

impl LazyDb<'_> {
    fn real(&self) -> Result<RealDb<'_>, EdgeError> {
        Ok(RealDb {
            layout: self.layout,
            mig: secrets::load_mig(self.layout, self.sealer)?,
        })
    }
}

impl upgrade::Database for LazyDb<'_> {
    fn dump(&self, file: &Path) -> Result<(), EdgeError> {
        self.real()?.dump(file)
    }
    fn restore(&self, file: &Path) -> Result<(), EdgeError> {
        self.real()?.restore(file)
    }
    fn migrate(&self, release: &Path) -> Result<(), EdgeError> {
        self.real()?.migrate(release)
    }
}

/// Runs `pda-edge`; returns the exit code.
pub fn main(service: &str, dir: &Path, m: &Matches) -> i32 {
    let Some((name, sub)) = m.subcommand() else {
        return EXIT_CONFIG;
    };
    match run(dir, name, sub) {
        Ok(()) => 0,
        Err(e) => fail(service, &e),
    }
}
