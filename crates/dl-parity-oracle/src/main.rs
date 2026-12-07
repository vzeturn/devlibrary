//! `parity-oracle`: `snapshot` a database, `diff` two snapshots (ADR 0244, RT-2195).
//! Exit codes: 0 = equal (or snapshot written), 1 = differences, 2 = error.

use std::path::Path;

use dl_cli::{Arg, Command};
use dl_parity_oracle::{EXIT_ERROR, Error, exit_code, run_diff, snapshot};

fn cli() -> Command {
    Command::new("parity-oracle")
        .version(env!("CARGO_PKG_VERSION"))
        .about("POS WIN parity oracle: database snapshots and their diff (ADR 0244)")
        .subcommand_required()
        .subcommand(
            Command::new("snapshot")
                .about("Read every user table (SELECT only) into JSON lines + manifest.json")
                .arg(
                    Arg::option("sql")
                        .env("PARITY_ORACLE_SQL")
                        .value_name("URL")
                        .help("dl-tds URL (sqlserver://user:pw@host:port?encrypt=disable); prefer the env var"),
                )
                .arg(Arg::option("database").help("Database (overrides the URL's)"))
                .arg(Arg::option("tables").help("Comma list of [schema.]table (default: every user table)"))
                .arg(Arg::option("out").required().value_name("DIR").help("Snapshot directory")),
        )
        .subcommand(
            Command::new("diff")
                .about("Compare snapshot A (reference) with B; writes report.json + report.md")
                .arg(Arg::positional("a").required().help("Snapshot directory A"))
                .arg(Arg::positional("b").required().help("Snapshot directory B"))
                .arg(Arg::option("rules").value_name("FILE").help("oracle-ignore.toml"))
                .arg(Arg::option("out").required().value_name("DIR").help("Report directory")),
        )
}

fn snapshot_cmd(m: &dl_cli::Matches) -> Result<(), Error> {
    let url = m
        .value("sql")
        .ok_or_else(|| Error::new("--sql or PARITY_ORACLE_SQL is required"))?;
    let mut cfg: dl_tds::Config = url
        .parse()
        .map_err(|e| Error::new(format!("--sql is not a dl-tds URL: {e}")))?;
    if let Some(db) = m.value("database") {
        cfg = cfg.with_database(db);
    }
    let tables: Option<Vec<String>> = m.value("tables").map(|t| {
        t.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    });
    let out = Path::new(m.value("out").unwrap_or_default());
    let snap = snapshot::take(&cfg, tables.as_deref())?;
    snapshot::write(&snap, out)?;
    let rows: usize = snap.tables.values().map(|t| t.rows.len()).sum();
    println!(
        "snapshot of {}: {} table(s), {rows} row(s) -> {}",
        snap.database,
        snap.tables.len(),
        out.display()
    );
    Ok(())
}

fn main() {
    let m = cli().parse_env_or_exit();
    let code = match m.subcommand() {
        Some(("snapshot", s)) => match snapshot_cmd(s) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                EXIT_ERROR
            }
        },
        Some(("diff", d)) => {
            let out = Path::new(d.value("out").unwrap_or_default());
            let outcome = run_diff(
                Path::new(d.value("a").unwrap_or_default()),
                Path::new(d.value("b").unwrap_or_default()),
                d.value("rules").map(Path::new),
                out,
            );
            match &outcome {
                Ok(r) => println!(
                    "{} difference(s) in {} table(s); report in {}",
                    r.differences(),
                    r.tables.len(),
                    out.display()
                ),
                Err(e) => eprintln!("error: {e}"),
            }
            exit_code(&outcome)
        }
        _ => EXIT_ERROR,
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    #[test]
    fn cli_is_valid() {
        super::cli().debug_assert();
    }
}
